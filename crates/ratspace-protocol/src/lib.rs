//! Reliable, ordered session streams. Local DMA-BUF viewers use their own socket.
//! All numbers are little endian. Channel zero carries session control. Other
//! channels identify panes within one live host generation.
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind, Read, Write};

pub mod flow;
pub mod model;

pub const VERSION: u16 = 1;
pub const CELLS: u32 = 1;
pub const GRAPHICS: u32 = 2;
pub const INPUT: u32 = 4;
pub const PORTS: u32 = 8;
pub const COMPONENTS: u32 = 16;
pub const CAPABILITIES: u32 = CELLS | GRAPHICS | INPUT | PORTS | COMPONENTS;
pub const MAX_FRAME: usize = 8 * 1024 * 1024 + 4;
pub const MAX_CONTROL: usize = 1024 * 1024;
const MAGIC: &[u8; 4] = b"RSPC";

/// Exchange before any application frames. Unknown optional capabilities are ignored.
pub fn hello(out: &mut impl Write, caps: u32) -> io::Result<()> {
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    out.write_all(&caps.to_le_bytes())?;
    out.flush()
}

pub fn negotiate(input: &mut impl Read, caps: u32) -> io::Result<u32> {
    let mut buf = [0; 10];
    input.read_exact(&mut buf)?;
    if &buf[..4] != MAGIC || buf[4..6] != VERSION.to_le_bytes() {
        return Err(io::Error::other("incompatible Ratspace session protocol"));
    }
    let common = u32::from_le_bytes(buf[6..].try_into().unwrap()) & caps;
    if common & CELLS == 0 {
        return Err(io::Error::other("peer does not support cell updates"));
    }
    Ok(common)
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Workspace = 1,
    Grid = 2,
    Input = 3,
    Subscribe = 4,
    Ack = 5,
    Close = 6,
    Notice = 7,
    Port = 8,
    Clipboard = 9,
    Action = 10,
    Stats = 11,
    Component = 12,
}

impl Kind {
    fn parse(n: u8) -> io::Result<Self> {
        use Kind::*;
        Ok(match n {
            1 => Workspace,
            2 => Grid,
            3 => Input,
            4 => Subscribe,
            5 => Ack,
            6 => Close,
            7 => Notice,
            8 => Port,
            9 => Clipboard,
            10 => Action,
            11 => Stats,
            12 => Component,
            _ => return Err(ErrorKind::InvalidData.into()),
        })
    }

    fn limit(self) -> usize {
        match self {
            Self::Grid => MAX_FRAME,
            Self::Ack | Self::Close => 0,
            Self::Subscribe | Self::Component => 4096,
            _ => MAX_CONTROL,
        }
    }
}

#[derive(Debug)]
pub struct Packet {
    pub kind: Kind,
    pub pane: u64,
    pub bytes: Vec<u8>,
}

impl Packet {
    pub fn new(kind: Kind, pane: u64, bytes: Vec<u8>) -> Self {
        Self { kind, pane, bytes }
    }

    pub fn read(input: &mut impl Read) -> io::Result<Self> {
        let mut h = [0; 17];
        input.read_exact(&mut h)?;
        let kind = Kind::parse(h[0])?;
        let pane = u64::from_le_bytes(h[1..9].try_into().unwrap());
        let n = u32::from_le_bytes(h[9..13].try_into().unwrap()) as usize;
        let size = u32::from_le_bytes(h[13..17].try_into().unwrap()) as usize;
        if n > size || size > kind.limit() || (n == 0 && size != 0) {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; n];
        input.read_exact(&mut bytes)?;
        if n < size {
            bytes =
                lz4_flex::block::decompress(&bytes, size).map_err(|_| ErrorKind::InvalidData)?;
            if bytes.len() != size {
                return Err(ErrorKind::InvalidData.into());
            }
        }
        Ok(Self { kind, pane, bytes })
    }

    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let size = self.bytes.len();
        if size > self.kind.limit() {
            return Err(ErrorKind::InvalidInput.into());
        }
        let compressed;
        let mut data = &self.bytes;
        if size >= 512 {
            compressed = lz4_flex::block::compress(data);
            if compressed.len() < size {
                data = &compressed;
            }
        }
        let mut h = [0; 17];
        h[0] = self.kind as u8;
        h[1..9].copy_from_slice(&self.pane.to_le_bytes());
        h[9..13].copy_from_slice(&(data.len() as u32).to_le_bytes());
        h[13..17].copy_from_slice(&(size as u32).to_le_bytes());
        out.write_all(&h)?;
        out.write_all(data)?;
        out.flush()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Subscription {
    /// An empty list means no visible panes.
    pub panes: Vec<u64>,
    pub max_width: u16,
    pub max_height: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiate_version_and_intersection() {
        let mut buf = vec![];
        hello(&mut buf, CELLS | INPUT).unwrap();
        assert_eq!(negotiate(&mut &buf[..], CELLS | GRAPHICS).unwrap(), CELLS);
        buf[4] += 1;
        assert!(negotiate(&mut &buf[..], CAPABILITIES).is_err());
    }

    #[test]
    fn compressed_and_plain_frames_share_a_stream() {
        let mut buf = vec![];
        for n in [8, 40000] {
            Packet::new(Kind::Grid, 7, vec![42; n])
                .write(&mut buf)
                .unwrap();
        }
        assert!(buf.len() < 512);
        let mut input = &buf[..];
        for n in [8, 40000] {
            let p = Packet::read(&mut input).unwrap();
            assert_eq!(p.pane, 7);
            assert_eq!(p.bytes, vec![42; n]);
        }
        assert!(input.is_empty());
    }

    #[test]
    fn reject_huge_and_truncated_frames() {
        let mut buf = vec![];
        Packet::new(Kind::Grid, 2, vec![0; 64])
            .write(&mut buf)
            .unwrap();
        assert!(Packet::read(&mut &buf[..50]).is_err());
        buf[13..17].fill(255);
        assert!(Packet::read(&mut &buf[..]).is_err());
    }
}
