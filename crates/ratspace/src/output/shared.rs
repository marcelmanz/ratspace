//! Software presentation for a local session. The host retains one output image.
//! The viewer copies damage before acknowledging it, so the two never race.
use crate::{
    compositor::state::State,
    session::wire::{self, Reply},
};
use anyhow::{Context, Result, ensure};
use memmap2::MmapMut;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, damage::OutputDamageTracker, element::memory::MemoryRenderBuffer,
            pixman::PixmanRenderer,
        },
    },
    output::Output,
    reexports::pixman::{FormatCode, Image},
    utils::{Rectangle, Transform},
};
use std::{
    fs::File,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{fs::FileExt, net::UnixStream},
    },
};

const FORMAT: Fourcc = Fourcc::Abgr8888;

pub(crate) fn check_size(width: i32, height: i32) -> Result<()> {
    ensure!(
        (1..=8192).contains(&width)
            && (1..=8192).contains(&height)
            && width * height <= 4096 * 2160,
        "viewer resolution exceeds the virtual output limit"
    );
    Ok(())
}

pub(crate) struct Surface {
    file: File,
    mapping: MmapMut,
    size: (i32, i32),
    tracker: OutputDamageTracker,
    first: bool,
}

impl Surface {
    pub fn new(output: &Output, width: i32, height: i32) -> Result<Self> {
        check_size(width, height)?;
        let file = File::from(memfd_create(
            c"ratspace-frame",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        file.set_len((width * height * 4) as u64)?;
        // SAFETY: this is a fresh, private memfd. Seal its size and forbid
        // additional writers before passing a descriptor to the viewer.
        let mapping = unsafe { MmapMut::map_mut(&file)? };
        fcntl_add_seals(
            &file,
            SealFlags::SHRINK | SealFlags::GROW | SealFlags::FUTURE_WRITE | SealFlags::SEAL,
        )?;
        Ok(Self {
            file,
            mapping,
            size: (width, height),
            tracker: OutputDamageTracker::from_output(output),
            first: true,
        })
    }

    pub fn present(
        &mut self,
        renderer: &mut PixmanRenderer,
        state: &State,
        output: &Output,
        socket: &UnixStream,
    ) -> Result<bool> {
        let (width, height) = self.size;
        let format = FormatCode::try_from(FORMAT).expect("pixman supports ABGR8888");
        // SAFETY: the page-aligned mapping is width*height*4 bytes. Both the
        // target and its borrow are dropped before this method returns.
        let mut image = unsafe {
            Image::from_raw_mut(
                format,
                width as usize,
                height as usize,
                self.mapping.as_mut_ptr().cast(),
                width as usize * 4,
                false,
            )
        }
        .context("create shared frame")?;
        let mut target = renderer.bind(&mut image)?;
        let elements = super::scene::elements(state, renderer, output)?;
        let rendered = self.tracker.render_output(
            renderer,
            &mut target,
            usize::from(!self.first),
            &elements,
            state.output_clear_color(),
        )?;
        let Some(area) = rendered
            .damage
            .and_then(|rects| rects.iter().copied().reduce(Rectangle::merge))
        else {
            return Ok(false);
        };
        let damage = [area.loc.x, area.loc.y, area.size.w, area.size.h];
        wire::send(
            socket,
            &Reply::Frame {
                width,
                height,
                damage,
            },
            self.first.then(|| self.file.as_fd()),
        )?;
        self.first = false;
        Ok(true)
    }
}

/// A viewer never maps writable memory supplied by another process. Read only
/// the changed rows into the texture backing store, with no staging allocation.
pub(crate) struct Frame {
    file: File,
    pub size: (i32, i32),
    pub pixels: MemoryRenderBuffer,
}

impl Frame {
    pub fn new(fd: OwnedFd, width: i32, height: i32) -> Result<Self> {
        check_size(width, height)?;
        let size = (width, height);
        Ok(Self {
            file: File::from(fd),
            size,
            pixels: MemoryRenderBuffer::new(FORMAT, size, 1, Transform::Normal, None),
        })
    }

    pub fn update(&mut self, size: (i32, i32), [x, y, w, h]: [i32; 4]) -> Result<()> {
        let (width, height) = size;
        ensure!(
            self.size == size
                && (1..=width).contains(&w)
                && (1..=height).contains(&h)
                && (0..=width - w).contains(&x)
                && (0..=height - h).contains(&y),
            "invalid viewer frame damage"
        );
        self.pixels.render().draw(|bytes| -> io::Result<_> {
            let stride = width as usize * 4;
            let start = y as usize * stride;
            let rows = &mut bytes[start..start + h as usize * stride];
            if w * 2 >= width {
                self.file.read_exact_at(rows, start as u64)?;
            } else {
                let left = x as usize * 4;
                for (n, row) in rows.chunks_exact_mut(stride).enumerate() {
                    self.file.read_exact_at(
                        &mut row[left..left + w as usize * 4],
                        (start + stride * n + left) as u64,
                    )?;
                }
            }
            Ok(vec![Rectangle::new((x, y).into(), (w, h).into())])
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate_before_reading_shared_frames() {
        assert!(check_size(8192, 8192).is_err());
        let file = tempfile::tempfile().unwrap();
        file.set_len(8 * 8 * 4).unwrap();
        let mut frame = Frame::new(file.into(), 8, 8).unwrap();
        frame.update((8, 8), [2, 2, 1, 1]).unwrap();
        frame.update((8, 8), [0, 0, 8, 8]).unwrap();
        assert!(frame.update((8, 8), [7, 0, 2, 2]).is_err());
        assert!(frame.update((8, 8), [0, 0, -1, 2]).is_err());
        assert!(frame.update((9, 9), [0, 0, 1, 1]).is_err());
        assert!(frame.update((8, 8), [i32::MAX, 0, 1, 1]).is_err());
    }
}
