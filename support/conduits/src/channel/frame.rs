//! Length-prefixed rkyv framing over any async byte stream.
//!
//! Wire format: `[4 bytes: u32 BE length][rkyv payload]`
//!
//! Maximum frame size is 1 MB.

use rancor::Strategy;
use rkyv::{Archive, Deserialize, api::high::HighValidator, de::Pool, util::AlignedVec};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The largest payload a frame may carry.
pub const MAX_FRAME: u32 = 1024 * 1024;

/// Write a message as a length-prefixed rkyv frame.
pub async fn write<W, T>(w: &mut W, msg: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: for<'a> rkyv::Serialize<
            rkyv::api::high::HighSerializer<
                AlignedVec,
                rkyv::ser::allocator::ArenaHandle<'a>,
                rancor::Error,
            >,
        >,
{
    let payload = rkyv::to_bytes::<rancor::Error>(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let len = payload.len() as u32;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(&payload).await?;
    w.flush().await
}

/// Read a length-prefixed rkyv frame. Returns `None` on clean EOF.
pub async fn read<R, T>(r: &mut R) -> io::Result<Option<T>>
where
    R: AsyncRead + Unpin,
    T: Archive,
    T::Archived: for<'a> rkyv::bytecheck::CheckBytes<HighValidator<'a, rancor::Error>>
        + Deserialize<T, Strategy<Pool, rancor::Error>>,
{
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }

    let len = u32::from_be_bytes(len_buf);
    if len > MAX_FRAME {
        // This almost always means the stream has desynced: we're reading
        // bytes from the middle of a payload as if they were a length prefix.
        // Show the bytes in ASCII-ish form to help identify which payload.
        let ascii: String = len_buf
            .iter()
            .map(|b| if (0x20..=0x7e).contains(b) { *b as char } else { '·' })
            .collect();
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "frame too large: {len} bytes (max {MAX_FRAME}) — len bytes = {len_buf:02x?} (\"{ascii}\") — stream desynced"
            ),
        ));
    }

    let mut buf: AlignedVec<16> = AlignedVec::with_capacity(len as usize);
    buf.resize(len as usize, 0);
    r.read_exact(&mut buf[..]).await?;

    rkyv::from_bytes::<T, rancor::Error>(&buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
        .map(Some)
}
