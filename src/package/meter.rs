use crate::{Error, Result};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IoStats {
    pub metadata_bytes: u64,
    pub body_bytes: u64,
    pub reads: u64,
    pub seeks: u64,
    pub tiles_verified: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadCost {
    Metadata,
    Body,
}

pub(crate) struct Meter<R> {
    inner: R,
    pub stats: IoStats,
    position: u64,
    pub remaining: Option<u64>,
}

impl<R: Read + Seek> Meter<R> {
    pub fn new(mut inner: R) -> Result<(Self, u64)> {
        let len = inner.seek(SeekFrom::End(0))?;
        Ok((Self { inner, stats: IoStats { seeks: 1, ..IoStats::default() }, position: len, remaining: None }, len))
    }

    pub fn inner(self) -> R {
        self.inner
    }

    pub fn read_at(&mut self, range: Range<u64>, cost: ReadCost) -> Result<Vec<u8>> {
        let length = range.end.checked_sub(range.start)
            .ok_or_else(|| Error::format("reversed physical read"))?;
        if let (ReadCost::Body, Some(remaining)) = (cost, self.remaining) {
            if length > remaining {
                return Err(Error::Budget { needed: length, remaining });
            }
        }
        let capacity = usize::try_from(length).map_err(|_| Error::contract("physical read is too large"))?;
        let mut bytes = vec![0; capacity];
        if self.position != range.start {
            self.position = self.inner.seek(SeekFrom::Start(range.start))?;
            self.stats.seeks += 1;
            if self.position != range.start {
                return Err(Error::format("source sought to unexpected offset"));
            }
        }
        let mut filled = 0;
        while filled < capacity {
            match self.inner.read(&mut bytes[filled..]) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!(
                    "physical range {}..{} ends at {}", range.start, range.end, self.position
                )).into()),
                Ok(count) => {
                    let count_u64 = count as u64;
                    filled += count;
                    self.position += count_u64;
                    self.stats.reads += 1;
                    match cost {
                        ReadCost::Metadata => self.stats.metadata_bytes += count_u64,
                        ReadCost::Body => {
                            self.stats.body_bytes += count_u64;
                            if let Some(remaining) = &mut self.remaining {
                                *remaining -= count_u64;
                            }
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(bytes)
    }
}
