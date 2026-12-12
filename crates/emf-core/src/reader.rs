use crate::header::{EmfError, EmfHeader};
use crate::records::EMR_EOF;

/// One EMF record. `data` is the complete record, including the 8-byte
/// `EMR` header (`iType`, `nSize`).
#[derive(Clone, Debug)]
pub struct Record {
    pub kind: u32,
    pub size: u32,
    pub data: Vec<u8>,
}

impl Record {
    pub fn new(kind: u32, data: Vec<u8>) -> Self {
        let size = data.len() as u32;
        Self { kind, size, data }
    }

    pub fn name(&self) -> &'static str {
        crate::records::record_name(self.kind)
    }
}

/// A parsed EMF file. The header is stored separately; `records` does not
/// include the header record.
#[derive(Clone, Debug)]
pub struct EmfFile {
    pub header: EmfHeader,
    pub records: Vec<Record>,
}

impl EmfFile {
    pub fn parse(data: &[u8]) -> Result<Self, EmfError> {
        let header = EmfHeader::parse(data)?;
        let header_size = header.size as usize;
        if header_size > data.len() {
            return Err(EmfError::Truncated {
                expected: header_size,
                actual: data.len(),
            });
        }

        let mut pos = header_size;
        let mut records = Vec::new();
        let mut index = 0usize;
        while pos + 8 <= data.len() {
            let kind = crate::u32_at(data, pos).unwrap_or(0);
            let size = crate::u32_at(data, pos + 4).unwrap_or(0);
            if size < 8 || pos + size as usize > data.len() {
                return Err(EmfError::BadRecord {
                    index,
                    offset: pos,
                    size,
                });
            }
            records.push(Record {
                kind,
                size,
                data: data[pos..pos + size as usize].to_vec(),
            });
            pos += size as usize;
            index += 1;
            if kind == EMR_EOF {
                break;
            }
        }

        Ok(Self { header, records })
    }

    /// Number of records including the header record.
    pub fn record_count(&self) -> usize {
        1 + self.records.len()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let total_bytes =
            self.header.size as usize + self.records.iter().map(|r| r.data.len()).sum::<usize>();
        let total_records = self.record_count() as u32;
        let mut out = self.header.to_bytes(total_bytes as u32, total_records);
        for r in &self.records {
            out.extend_from_slice(&r.data);
        }
        out
    }
}
