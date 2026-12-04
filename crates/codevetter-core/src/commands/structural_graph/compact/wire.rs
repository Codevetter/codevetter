use flate2::{write::ZlibEncoder, Compression, Decompress, FlushDecompress, Status};
use sha2::{Digest, Sha256};
use std::io::Write;

pub const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"CVGRAPH\x01";

pub type Result<T> = std::result::Result<T, String>;

pub fn encode(payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(invalid("uncompressed size exceeds the format limit"));
    }
    let mut file = MAGIC.to_vec();
    file.extend_from_slice(&Sha256::digest(payload));
    let mut encoder = ZlibEncoder::new(file, Compression::best());
    encoder
        .write_all(payload)
        .map_err(|error| error.to_string())?;
    let file = encoder.finish().map_err(|error| error.to_string())?;
    if file.len() > MAX_FILE_BYTES {
        return Err(invalid("compressed size exceeds the format limit"));
    }
    Ok(file)
}

pub fn decode(file: &[u8]) -> Result<Vec<u8>> {
    if file.len() > MAX_FILE_BYTES {
        return Err(invalid("compressed size exceeds the format limit"));
    }
    let fields = file
        .strip_prefix(MAGIC)
        .ok_or_else(|| invalid("unknown format or version"))?;
    let (digest, compressed) = fields
        .split_at_checked(32)
        .ok_or_else(|| invalid("missing digest"))?;
    let (raw, consumed) = inflate(compressed)?;
    if consumed != compressed.len() || &Sha256::digest(&raw)[..] != digest {
        return Err(invalid("size or integrity check failed"));
    }
    Ok(raw)
}

fn inflate(compressed: &[u8]) -> Result<(Vec<u8>, usize)> {
    let mut decoder = Decompress::new(true);
    let mut raw = Vec::new();
    let mut chunk = [0; 32 * 1024];
    loop {
        let consumed = decoder.total_in() as usize;
        let status = decoder
            .decompress(&compressed[consumed..], &mut chunk, FlushDecompress::None)
            .map_err(|error| invalid(&error.to_string()))?;
        let written = decoder.total_out() as usize - raw.len();
        if decoder.total_out() as usize > MAX_PAYLOAD_BYTES {
            return Err(invalid("uncompressed size exceeds the format limit"));
        }
        raw.extend_from_slice(&chunk[..written]);
        let position = decoder.total_in() as usize;
        if status == Status::StreamEnd {
            return Ok((raw, position));
        }
        if consumed == position && written == 0 {
            return Err(invalid("incomplete compressed stream"));
        }
    }
}

pub fn frame(out: &mut Vec<u8>, data: &[u8]) -> Result<()> {
    let len = u32::try_from(data.len()).map_err(|_| invalid("column too large"))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(data);
    Ok(())
}

pub fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        out.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

pub fn signed(value: i64) -> u64 {
    (value << 1 ^ value >> 63) as u64
}

pub fn invalid(message: &str) -> String {
    format!("Invalid compact graph: {message}")
}

#[derive(Clone, Copy)]
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self
            .0
            .split_at_checked(length)
            .ok_or_else(|| invalid("truncated column"))?;
        self.0 = rest;
        Ok(bytes)
    }

    pub fn frame(&mut self) -> Result<&'a [u8]> {
        let length = u32::from_le_bytes(self.take(4)?.try_into().unwrap());
        self.take(length as usize)
    }

    pub fn varint(&mut self) -> Result<u64> {
        let mut result = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.take(1)?[0];
            if shift == 63 && byte > 1 {
                break;
            }
            result |= u64::from(byte & 127) << shift;
            if byte < 128 {
                return Ok(result);
            }
        }
        Err(invalid("variable-length number overflow"))
    }

    pub fn signed(&mut self) -> Result<i64> {
        let value = self.varint()?;
        Ok((value >> 1) as i64 ^ -((value & 1) as i64))
    }

    pub fn finish(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(invalid("unused column data"))
        }
    }
}

pub fn write_columns<const N: usize>(out: &mut Vec<u8>, cols: [Vec<u8>; N]) -> Result<()> {
    for col in cols {
        frame(out, &col)?;
    }
    Ok(())
}

pub fn read_columns<'a, const N: usize>(input: &mut Reader<'a>) -> Result<[Reader<'a>; N]> {
    let mut columns = [Reader::new(&[]); N];
    for col in &mut columns {
        *col = Reader::new(input.frame()?);
    }
    Ok(columns)
}
