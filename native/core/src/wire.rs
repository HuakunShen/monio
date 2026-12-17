//! v0 control framing: 4-byte big-endian length + UTF-8 JSON. Bounded; rejects oversize.
use std::io::{self, Read, Write};

pub const MAX_FRAME: usize = 256 * 1024;

pub fn write_frame<W: Write>(w: &mut W, body: &[u8]) -> io::Result<()> {
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame too large",
        ));
    }
    w.write_all(&(body.len() as u32).to_be_bytes())?;
    w.write_all(body)?;
    w.flush()
}

/// Returns Ok(None) on clean EOF before a new frame starts.
pub fn read_frame<R: Read>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_be_bytes(len) as usize;
    if n == 0 || n > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "illegal frame length",
        ));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?; // a half packet is an error, not EOF
    Ok(Some(buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_limits() {
        let mut v = Vec::new();
        write_frame(&mut v, b"{}").unwrap();
        assert_eq!(read_frame(&mut &v[..]).unwrap().unwrap(), b"{}");
        assert!(read_frame(&mut &[][..]).unwrap().is_none());
        let huge = (MAX_FRAME as u32 + 1).to_be_bytes();
        assert!(read_frame(&mut &huge[..]).is_err());
        assert!(read_frame(&mut &[0, 0, 0, 0][..]).is_err());
        assert!(read_frame(&mut &[0, 0, 0, 9, 1][..]).is_err()); // half packet
        assert!(write_frame(&mut Vec::new(), &vec![0; MAX_FRAME + 1]).is_err());
    }
}
