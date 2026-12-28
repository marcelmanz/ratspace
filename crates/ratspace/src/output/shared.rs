//! Local session frames. GPU viewers exchange DMA-BUFs. Software viewers
//! copy damage from one sealed shared image before acknowledging it.
mod damage;
pub(crate) mod gpu;
mod thumbnail;

use damage::Damage;

use crate::{
    compositor::state::State,
    session::wire::{self, Reply},
};
use anyhow::{Context, Result, ensure};
use memmap2::{MmapMut, MmapOptions, MmapRaw};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, fcntl_get_seals, memfd_create};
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
        unix::net::UnixStream,
    },
};

const FORMAT: Fourcc = Fourcc::Abgr8888;
const FRAME_SEALS: SealFlags = SealFlags::SHRINK
    .union(SealFlags::GROW)
    .union(SealFlags::FUTURE_WRITE);

pub(crate) fn check_size(width: i32, height: i32) -> Result<()> {
    ensure!(
        (1..=8192).contains(&width)
            && (1..=8192).contains(&height)
            && width * height <= 4096 * 2160,
        "viewer resolution exceeds the virtual output limit"
    );
    Ok(())
}

fn check_damage((width, height): (i32, i32), [x, y, w, h]: [i32; 4]) -> Result<()> {
    ensure!(
        (1..=width).contains(&w)
            && (1..=height).contains(&h)
            && (0..=width - w).contains(&x)
            && (0..=height - h).contains(&y),
        "invalid viewer frame damage"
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
    pub(crate) fn pixels(&self) -> Option<(&[u8], usize)> {
        (!self.first).then_some((&self.mapping, self.size.0 as usize * 4))
    }

    pub(crate) fn snapshot_region(
        &self,
        rect: Rectangle<i32, smithay::utils::Physical>,
    ) -> Option<MemoryRenderBuffer> {
        if self.first
            || rect.is_empty()
            || !Rectangle::from_size(self.size.into()).contains_rect(rect)
        {
            return None;
        }
        let mut pixels = MemoryRenderBuffer::new(
            FORMAT,
            (rect.size.w, rect.size.h),
            1,
            Transform::Normal,
            None,
        );
        let stride = self.size.0 as usize * 4;
        let start = rect.loc.y as usize * stride + rect.loc.x as usize * 4;
        let _ = pixels.render().draw(|bytes| {
            for (i, dst) in bytes.chunks_exact_mut(rect.size.w as usize * 4).enumerate() {
                let offset = start + i * stride;
                dst.copy_from_slice(&self.mapping[offset..offset + dst.len()]);
            }
            Ok::<_, std::convert::Infallible>(vec![Rectangle::from_size(
                (rect.size.w, rect.size.h).into(),
            )])
        });
        Some(pixels)
    }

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
        fcntl_add_seals(&file, FRAME_SEALS | SealFlags::SEAL)?;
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
        let mut elements = super::scene::elements(state, renderer, output)?;
        thumbnail::prepare(
            renderer,
            &mut elements,
            output.current_scale().fractional_scale(),
            self.size,
        )?;
        let rendered = self.tracker.render_output(
            renderer,
            &mut target,
            usize::from(!self.first),
            &elements,
            state.output_clear_color(),
        )?;
        let Some(damage) = rendered.damage.and_then(|rects| Damage::from_rects(rects)) else {
            return Ok(false);
        };
        self.publish(socket, damage)
    }

    fn publish(&mut self, socket: &UnixStream, damage: Damage) -> Result<bool> {
        let (width, height) = self.size;
        wire::send(
            socket,
            &Reply::Frame {
                width,
                height,
                damage: damage.bounds,
                regions: damage.regions,
            },
            self.first.then(|| self.file.as_fd()),
        )?;
        self.first = false;
        Ok(true)
    }
}

pub(crate) enum ViewFrame {
    Memory(Box<Frame>),
    Gpu(Box<gpu::GpuFrame>),
}

/// Keep a read-only mapping for the attachment. Only the local texture
/// backing store is read after the viewer acknowledges a frame.
pub(crate) struct Frame {
    source: MmapRaw,
    pub size: (i32, i32),
    pub pixels: MemoryRenderBuffer,
}

impl Frame {
    pub fn new(fd: OwnedFd, width: i32, height: i32) -> Result<Self> {
        check_size(width, height)?;
        let size = (width, height);
        let file = File::from(fd);
        let len = width as usize * height as usize * 4;
        // Check seals before length so a peer cannot truncate the mapping.
        ensure!(
            fcntl_get_seals(&file)?.contains(FRAME_SEALS),
            "unsealed viewer frame"
        );
        ensure!(
            file.metadata()?.len() == len as u64,
            "invalid viewer frame length"
        );
        Ok(Self {
            source: MmapOptions::new().len(len).map_raw_read_only(&file)?,
            size,
            pixels: MemoryRenderBuffer::new(FORMAT, size, 1, Transform::Normal, None),
        })
    }

    pub fn update(&mut self, size: (i32, i32), regions: &[[i32; 4]]) -> Result<()> {
        let (width, _) = size;
        ensure!(self.size == size, "viewer frame size changed");
        damage::validate(size, regions)?;
        self.pixels.render().draw(|bytes| -> io::Result<_> {
            assert_eq!(bytes.len(), self.source.len());
            let stride = width as usize * 4;
            let mut damage = Vec::with_capacity(regions.len());
            for &[x, y, w, h] in regions {
                let start = y as usize * stride;
                let rows = &mut bytes[start..start + h as usize * stride];
                let copy = |dst: &mut [u8], offset: usize| {
                    // SAFETY: the sealed mapping spans the validated frame, and the
                    // damage check bounds each copy. The host waits for Ready before
                    // writing again. Never borrow shared bytes as a Rust slice.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            self.source.as_ptr().add(offset),
                            dst.as_mut_ptr(),
                            dst.len(),
                        );
                    }
                };
                if w == width {
                    copy(rows, start);
                } else {
                    let left = x as usize * 4;
                    for (n, row) in rows.chunks_exact_mut(stride).enumerate() {
                        copy(
                            &mut row[left..left + w as usize * 4],
                            start + stride * n + left,
                        );
                    }
                }
                damage.push(Rectangle::new((x, y).into(), (w, h).into()));
            }
            Ok(damage)
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_screen_damage_does_not_copy_the_other_pane() {
        let file = File::from(memfd_create(c"test", MemfdFlags::ALLOW_SEALING).unwrap());
        file.set_len(4 * 3 * 4).unwrap();
        // SAFETY: this test owns the fresh memfd and serializes all reads and writes.
        let mut host = unsafe { MmapMut::map_mut(&file).unwrap() };
        fcntl_add_seals(&file, FRAME_SEALS).unwrap();
        let mut frame = Frame::new(file.into(), 4, 3).unwrap();
        host.fill(1);
        frame.update((4, 3), &[[0, 0, 4, 3]]).unwrap();
        host.fill(2);
        frame.update((4, 3), &[[2, 1, 2, 2]]).unwrap();
        frame
            .pixels
            .render()
            .draw(|bytes| -> io::Result<_> {
                assert_eq!(&bytes[..16], &[1; 16]);
                for row in bytes[16..].as_chunks::<16>().0 {
                    assert_eq!(&row[..8], &[1; 8]);
                    assert_eq!(&row[8..], &[2; 8]);
                }
                Ok(Vec::new())
            })
            .unwrap();
    }

    #[test]
    fn distant_updates_skip_the_gap_and_validate_before_copying() {
        let file = File::from(memfd_create(c"sparse", MemfdFlags::ALLOW_SEALING).unwrap());
        file.set_len(64).unwrap();
        // SAFETY: this test is the sole writer and updates synchronously.
        let mut host = unsafe { MmapMut::map_mut(&file).unwrap() };
        fcntl_add_seals(&file, FRAME_SEALS).unwrap();
        let mut frame = Frame::new(file.into(), 4, 4).unwrap();
        host.fill(5);
        frame.update((4, 4), &[[0, 0, 1, 1], [3, 3, 1, 1]]).unwrap();
        host.fill(9);
        assert!(frame.update((4, 4), &[[0, 0, 1, 1], [4, 4, 1, 1]]).is_err());
        frame
            .pixels
            .render()
            .draw(|bytes| -> io::Result<_> {
                assert_eq!(bytes[..4], [5; 4]);
                assert_eq!(bytes[4..60], [0; 56]);
                assert_eq!(bytes[60..], [5; 4]);
                Ok(Vec::new())
            })
            .unwrap();
    }

    #[test]
    fn validate_before_reading_shared_frames() {
        assert!(check_size(8192, 8192).is_err());
        let file = File::from(memfd_create(c"test", MemfdFlags::ALLOW_SEALING).unwrap());
        file.set_len(8 * 8 * 4).unwrap();
        assert!(Frame::new(file.try_clone().unwrap().into(), 8, 8).is_err());
        fcntl_add_seals(&file, FRAME_SEALS).unwrap();
        assert!(Frame::new(file.try_clone().unwrap().into(), 8, 9).is_err());
        let mut frame = Frame::new(file.into(), 8, 8).unwrap();
        frame.update((8, 8), &[[2, 2, 1, 1]]).unwrap();
        frame.update((8, 8), &[[0, 0, 8, 8]]).unwrap();
        assert!(frame.update((8, 8), &[[7, 0, 2, 2]]).is_err());
        assert!(frame.update((8, 8), &[[0, 0, -1, 2]]).is_err());
        assert!(frame.update((9, 9), &[[0, 0, 1, 1]]).is_err());
        assert!(frame.update((8, 8), &[[i32::MAX, 0, 1, 1]]).is_err());
    }
}
