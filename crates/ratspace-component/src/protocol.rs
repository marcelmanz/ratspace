//! Version 2 uses JSON lines for input and length-prefixed binary updates for display.
//! A reset starts with blank cells. Other updates depend on the previous update in order.
use crossterm::event::Event;
use ratatui::{
    buffer::{Buffer, Cell},
    layout::Rect,
    style::{Color, Modifier},
};
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind, Read, Write};

pub const VERSION: &str = "2";
pub const TICK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
/// Largest grid accepted by a component during a resize.
pub const MAX_CELLS: u32 = 262_144;
const MAX_FRAME: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub enum Request {
    Input(Event),
    Tick,
}

pub(super) fn area(width: u16, height: u16) -> io::Result<Rect> {
    if width == 0 || height == 0 || u32::from(width) * u32::from(height) > MAX_CELLS {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(Rect::new(0, 0, width, height))
}

// Stable tags independent of the Rust enum layout. Indexed and RGB carry extra bytes.
const COLORS: [Color; 17] = {
    use Color::*;
    [
        Reset,
        Black,
        Red,
        Green,
        Yellow,
        Blue,
        Magenta,
        Cyan,
        Gray,
        DarkGray,
        LightRed,
        LightGreen,
        LightYellow,
        LightBlue,
        LightMagenta,
        LightCyan,
        White,
    ]
};

fn write_color(out: &mut Vec<u8>, color: Color) {
    match color {
        Color::Indexed(i) => out.extend([17, i]),
        Color::Rgb(r, g, b) => out.extend([18, r, g, b]),
        c => out.push(COLORS.iter().position(|v| *v == c).unwrap() as u8),
    }
}

fn take<const N: usize>(input: &mut &[u8]) -> io::Result<[u8; N]> {
    let (bytes, rest) = input.split_first_chunk().ok_or(ErrorKind::InvalidData)?;
    *input = rest;
    Ok(*bytes)
}

fn read_color(data: &mut &[u8]) -> io::Result<Color> {
    match take::<1>(data)?[0] {
        17 => Ok(Color::Indexed(take::<1>(data)?[0])),
        18 => Ok(Color::from(take::<3>(data)?)),
        n => COLORS
            .get(n as usize)
            .copied()
            .ok_or(ErrorKind::InvalidData.into()),
    }
}

/// Reuse both the encoded packet and the last rendered buffer between draws.
#[derive(Default)]
pub(super) struct Encoder {
    previous: Buffer,
    bytes: Vec<u8>,
}

impl Encoder {
    pub fn send(&mut self, out: &mut impl Write, next: &mut Buffer) -> io::Result<()> {
        let Rect { width, height, .. } = next.area;
        area(width, height)?;
        let reset = self.previous.area != next.area;
        let old = &self.previous.content;
        let changed = |i: usize| {
            let prev = if reset { &Cell::EMPTY } else { &old[i] };
            &next.content[i] != prev
        };
        let packet = &mut self.bytes;
        packet.clear();
        packet.extend(width.to_le_bytes());
        packet.extend(height.to_le_bytes());
        packet.push(u8::from(reset));
        let mut i = 0;
        while i < next.content.len() {
            if !changed(i) {
                i += 1;
                continue;
            }
            let start = i;
            let first = &next.content[i];
            packet.extend((start as u32).to_le_bytes());
            let count = packet.len();
            packet.extend([0; 4]);
            write_color(packet, first.fg);
            write_color(packet, first.bg);
            write_color(packet, first.underline_color);
            packet.extend(first.modifier.bits().to_le_bytes());
            // Keep cell boundaries, including trailing cells of wide graphemes.
            loop {
                let cell = &next.content[i];
                if cell.symbol() != " " {
                    let bytes = cell.symbol().as_bytes();
                    if bytes.contains(&0) || bytes.len() > MAX_FRAME.saturating_sub(packet.len()) {
                        return Err(ErrorKind::InvalidData.into());
                    }
                    packet.extend_from_slice(bytes);
                }
                packet.push(0);
                i += 1;
                if i == next.content.len()
                    || !changed(i)
                    || next.content[i].style() != first.style()
                {
                    break;
                }
            }
            packet[count..count + 4].copy_from_slice(&((i - start) as u32).to_le_bytes());
        }
        if !reset && packet.len() == 5 {
            return Ok(());
        }
        if packet.len() > MAX_FRAME {
            return Err(ErrorKind::InvalidData.into());
        }
        out.write_all(&(packet.len() as u32).to_le_bytes())?;
        out.write_all(packet)?;
        out.flush()?;
        std::mem::swap(&mut self.previous, next);
        Ok(())
    }
}

/// Decoded off the compositor thread. A delta only allocates cells it changes.
pub struct Update {
    area: Rect,
    full: Option<Buffer>,
    cells: Vec<(usize, Cell)>,
}

impl Update {
    pub fn size(&self) -> (u16, u16) {
        (self.area.width, self.area.height)
    }

    pub fn apply(self, target: &mut Option<Buffer>) -> io::Result<()> {
        if let Some(full) = self.full {
            *target = Some(full);
            return Ok(());
        }
        let buffer = target
            .as_mut()
            .filter(|b| b.area == self.area)
            .ok_or(ErrorKind::InvalidData)?;
        for (index, cell) in self.cells {
            buffer.content[index] = cell;
        }
        Ok(())
    }
}

pub fn read_frame(reader: &mut impl Read, scratch: &mut Vec<u8>) -> io::Result<Update> {
    let mut prefix = [0; 4];
    reader.read_exact(&mut prefix)?;
    let len = u32::from_le_bytes(prefix) as usize;
    if len > MAX_FRAME {
        return Err(ErrorKind::InvalidData.into());
    }
    scratch.resize(len, 0);
    reader.read_exact(scratch)?;
    let mut data = scratch.as_slice();
    let area = area(
        u16::from_le_bytes(take(&mut data)?),
        u16::from_le_bytes(take(&mut data)?),
    )?;
    // Build complete frames here so resize allocation stays off the compositor thread.
    let mut full = match take::<1>(&mut data)? {
        [0] => None,
        [1] => Some(Buffer::empty(area)),
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    let mut cells = Vec::new();
    let mut end = 0;
    while !data.is_empty() {
        let start = u32::from_le_bytes(take(&mut data)?);
        let count = u32::from_le_bytes(take(&mut data)?);
        if start < end || start >= area.area() || count == 0 || count > area.area() - start {
            return Err(ErrorKind::InvalidData.into());
        }
        end = start + count;
        let mut base = Cell::EMPTY;
        base.fg = read_color(&mut data)?;
        base.bg = read_color(&mut data)?;
        base.underline_color = read_color(&mut data)?;
        base.modifier = Modifier::from_bits(u16::from_le_bytes(take(&mut data)?))
            .ok_or(ErrorKind::InvalidData)?;
        for i in start..end {
            let n = data
                .iter()
                .position(|b| *b == 0)
                .ok_or(ErrorKind::InvalidData)?;
            let mut cell = base.clone();
            if n > 0 {
                let symbol = std::str::from_utf8(&data[..n]).map_err(|_| ErrorKind::InvalidData)?;
                if symbol.chars().any(char::is_control) {
                    return Err(ErrorKind::InvalidData.into());
                }
                cell.set_symbol(symbol);
            }
            data = &data[n + 1..];
            if let Some(buffer) = full.as_mut() {
                buffer.content[i as usize] = cell;
            } else {
                cells.push((i as usize, cell));
            }
        }
    }
    Ok(Update { area, full, cells })
}

#[cfg(test)]
mod tests;
