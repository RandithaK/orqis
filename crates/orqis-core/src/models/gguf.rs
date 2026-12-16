use crate::traits::CoreError;
use orqis_protocol::ModelMeta;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MAGIC: &[u8; 4] = b"GGUF";
const MAX_STRING_LEN: u64 = 1 << 24;
const MAX_KV_COUNT: u64 = 1_000_000;

const TYPE_UINT8: u32 = 0;
const TYPE_INT8: u32 = 1;
const TYPE_UINT16: u32 = 2;
const TYPE_INT16: u32 = 3;
const TYPE_UINT32: u32 = 4;
const TYPE_INT32: u32 = 5;
const TYPE_FLOAT32: u32 = 6;
const TYPE_BOOL: u32 = 7;
const TYPE_STRING: u32 = 8;
const TYPE_ARRAY: u32 = 9;
const TYPE_UINT64: u32 = 10;
const TYPE_INT64: u32 = 11;
const TYPE_FLOAT64: u32 = 12;

#[derive(Debug, Clone, PartialEq)]
pub enum GgufValue {
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    F32(f32),
    Bool(bool),
    String(String),
    Array(Vec<GgufValue>),
    SkippedArray(u64),
    U64(u64),
    I64(i64),
    F64(f64),
}

impl GgufValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match *self {
            Self::U8(v) => Some(v as u32),
            Self::I8(v) if v >= 0 => Some(v as u32),
            Self::U16(v) => Some(v as u32),
            Self::I16(v) if v >= 0 => Some(v as u32),
            Self::U32(v) => Some(v),
            Self::I32(v) if v >= 0 => Some(v as u32),
            Self::U64(v) => u32::try_from(v).ok(),
            Self::I64(v) if v >= 0 => u32::try_from(v).ok(),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::U8(v) => Some(v as u64),
            Self::I8(v) if v >= 0 => Some(v as u64),
            Self::U16(v) => Some(v as u64),
            Self::I16(v) if v >= 0 => Some(v as u64),
            Self::U32(v) => Some(v as u64),
            Self::I32(v) if v >= 0 => Some(v as u64),
            Self::U64(v) => Some(v),
            Self::I64(v) if v >= 0 => Some(v as u64),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GgufInfo {
    pub version: u32,
    pub tensor_count: u64,
    pub metadata: BTreeMap<String, GgufValue>,
}

impl GgufInfo {
    pub fn get(&self, key: &str) -> Option<&GgufValue> {
        self.metadata.get(key)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.metadata.get(key).and_then(GgufValue::as_str)
    }

    pub fn get_u32(&self, key: &str) -> Option<u32> {
        self.metadata.get(key).and_then(GgufValue::as_u32)
    }

    pub fn architecture(&self) -> Option<&str> {
        self.get_str("general.architecture")
    }

    pub fn name(&self) -> Option<&str> {
        self.get_str("general.name")
    }

    pub fn quantization_version(&self) -> Option<u32> {
        self.get_u32("general.quantization_version")
    }

    pub fn tokenizer_model(&self) -> Option<&str> {
        self.get_str("tokenizer.ggml.model")
    }

    pub fn context_length(&self) -> Option<u32> {
        let arch = self.architecture()?;
        self.get_u32(&format!("{arch}.context_length"))
    }

    pub fn block_count(&self) -> Option<u32> {
        let arch = self.architecture()?;
        self.get_u32(&format!("{arch}.block_count"))
    }

    pub fn quantization(&self) -> Option<String> {
        self.get_u32("general.file_type").map(file_type_name)
    }

    pub fn size_label(&self) -> Option<&str> {
        self.get_str("general.size_label")
    }
}

pub fn file_type_name(ft: u32) -> String {
    match ft {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        38 => "MXFP4",
        other => return format!("type {other}"),
    }
    .to_string()
}

fn gguf_err(msg: impl Into<String>) -> CoreError {
    CoreError::Other(msg.into())
}

fn scalar_size(vtype: u32) -> Option<u64> {
    match vtype {
        TYPE_UINT8 | TYPE_INT8 | TYPE_BOOL => Some(1),
        TYPE_UINT16 | TYPE_INT16 => Some(2),
        TYPE_UINT32 | TYPE_INT32 | TYPE_FLOAT32 => Some(4),
        TYPE_UINT64 | TYPE_INT64 | TYPE_FLOAT64 => Some(8),
        _ => None,
    }
}

fn read_exact_arr<R: Read, const N: usize>(r: &mut R) -> Result<[u8; N], CoreError> {
    let mut buf = [0u8; N];
    r.read_exact(&mut buf)
        .map_err(|e| gguf_err(format!("unexpected end of file: {e}")))?;
    Ok(buf)
}

fn read_u8<R: Read>(r: &mut R) -> Result<u8, CoreError> {
    Ok(read_exact_arr::<R, 1>(r)?[0])
}

fn read_i8<R: Read>(r: &mut R) -> Result<i8, CoreError> {
    Ok(read_exact_arr::<R, 1>(r)?[0] as i8)
}

fn read_u16<R: Read>(r: &mut R) -> Result<u16, CoreError> {
    Ok(u16::from_le_bytes(read_exact_arr::<R, 2>(r)?))
}

fn read_i16<R: Read>(r: &mut R) -> Result<i16, CoreError> {
    Ok(i16::from_le_bytes(read_exact_arr::<R, 2>(r)?))
}

fn read_u32<R: Read>(r: &mut R) -> Result<u32, CoreError> {
    Ok(u32::from_le_bytes(read_exact_arr::<R, 4>(r)?))
}

fn read_i32<R: Read>(r: &mut R) -> Result<i32, CoreError> {
    Ok(i32::from_le_bytes(read_exact_arr::<R, 4>(r)?))
}

fn read_f32<R: Read>(r: &mut R) -> Result<f32, CoreError> {
    Ok(f32::from_le_bytes(read_exact_arr::<R, 4>(r)?))
}

fn read_u64<R: Read>(r: &mut R) -> Result<u64, CoreError> {
    Ok(u64::from_le_bytes(read_exact_arr::<R, 8>(r)?))
}

fn read_i64<R: Read>(r: &mut R) -> Result<i64, CoreError> {
    Ok(i64::from_le_bytes(read_exact_arr::<R, 8>(r)?))
}

fn read_f64<R: Read>(r: &mut R) -> Result<f64, CoreError> {
    Ok(f64::from_le_bytes(read_exact_arr::<R, 8>(r)?))
}

fn read_str<R: Read>(r: &mut R) -> Result<String, CoreError> {
    let n = read_u64(r)?;
    if n > MAX_STRING_LEN {
        return Err(gguf_err(format!("implausible string length {n}")));
    }
    let mut buf = vec![0u8; n as usize];
    r.read_exact(&mut buf)
        .map_err(|e| gguf_err(format!("unexpected end of file: {e}")))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn skip_bytes<R: Seek>(r: &mut R, n: u64, file_len: u64) -> Result<(), CoreError> {
    let pos = r.stream_position()?;
    let end = pos
        .checked_add(n)
        .ok_or_else(|| gguf_err("GGUF offset overflow"))?;
    if end > file_len {
        return Err(gguf_err("unexpected end of file"));
    }
    let delta = i64::try_from(n).map_err(|_| gguf_err("GGUF skip size overflow"))?;
    r.seek(SeekFrom::Current(delta))?;
    Ok(())
}

fn read_value<R: Read + Seek>(
    r: &mut R,
    vtype: u32,
    keep_array_limit: usize,
    file_len: u64,
) -> Result<GgufValue, CoreError> {
    match vtype {
        TYPE_UINT8 => Ok(GgufValue::U8(read_u8(r)?)),
        TYPE_INT8 => Ok(GgufValue::I8(read_i8(r)?)),
        TYPE_UINT16 => Ok(GgufValue::U16(read_u16(r)?)),
        TYPE_INT16 => Ok(GgufValue::I16(read_i16(r)?)),
        TYPE_UINT32 => Ok(GgufValue::U32(read_u32(r)?)),
        TYPE_INT32 => Ok(GgufValue::I32(read_i32(r)?)),
        TYPE_FLOAT32 => Ok(GgufValue::F32(read_f32(r)?)),
        TYPE_BOOL => Ok(GgufValue::Bool(read_u8(r)? != 0)),
        TYPE_STRING => Ok(GgufValue::String(read_str(r)?)),
        TYPE_UINT64 => Ok(GgufValue::U64(read_u64(r)?)),
        TYPE_INT64 => Ok(GgufValue::I64(read_i64(r)?)),
        TYPE_FLOAT64 => Ok(GgufValue::F64(read_f64(r)?)),
        TYPE_ARRAY => {
            let item_type = read_u32(r)?;
            let count = read_u64(r)?;
            if count <= keep_array_limit as u64 {
                let mut items = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    items.push(read_value(r, item_type, keep_array_limit, file_len)?);
                }
                Ok(GgufValue::Array(items))
            } else {
                if let Some(sz) = scalar_size(item_type) {
                    let bytes = sz
                        .checked_mul(count)
                        .ok_or_else(|| gguf_err("GGUF array size overflow"))?;
                    skip_bytes(r, bytes, file_len)?;
                } else if item_type == TYPE_STRING {
                    for _ in 0..count {
                        let slen = read_u64(r)?;
                        if slen > MAX_STRING_LEN {
                            return Err(gguf_err(format!("implausible string length {slen}")));
                        }
                        skip_bytes(r, slen, file_len)?;
                    }
                } else {
                    for _ in 0..count {
                        read_value(r, item_type, 0, file_len)?;
                    }
                }
                Ok(GgufValue::SkippedArray(count))
            }
        }
        other => Err(gguf_err(format!("unknown metadata type {other}"))),
    }
}

pub fn read_gguf(path: &Path, keep_array_limit: usize) -> Result<GgufInfo, CoreError> {
    let file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let mut reader = BufReader::new(file);

    let magic = read_exact_arr::<_, 4>(&mut reader)?;
    if &magic != MAGIC {
        return Err(gguf_err(format!("{} is not a GGUF file", path.display())));
    }
    let version = read_u32(&mut reader)?;
    if version < 2 {
        return Err(gguf_err(format!("GGUF v{version} is not supported")));
    }
    let tensor_count = read_u64(&mut reader)?;
    let kv_count = read_u64(&mut reader)?;
    if kv_count > MAX_KV_COUNT {
        return Err(gguf_err(format!("implausible GGUF kv_count {kv_count}")));
    }

    let mut metadata = BTreeMap::new();
    for _ in 0..kv_count {
        let key = read_str(&mut reader)?;
        let vtype = read_u32(&mut reader)?;
        let val = read_value(&mut reader, vtype, keep_array_limit, file_len)?;
        metadata.insert(key, val);
    }

    Ok(GgufInfo {
        version,
        tensor_count,
        metadata,
    })
}

pub fn read_gguf_meta(path: &Path) -> Result<ModelMeta, CoreError> {
    let info = read_gguf(path, 64)?;
    let arch = info.architecture();
    let heads = arch.and_then(|a| info.get_u32(&format!("{a}.attention.head_count")));
    let embd = arch.and_then(|a| info.get_u32(&format!("{a}.embedding_length")));
    let key_len = arch.and_then(|a| info.get_u32(&format!("{a}.attention.key_length")));
    let kv_heads = arch
        .and_then(|a| info.get_u32(&format!("{a}.attention.head_count_kv")))
        .or(heads);
    let head_dim = key_len.or_else(|| match (embd, heads) {
        (Some(e), Some(h)) if h > 0 => Some(e / h),
        _ => None,
    });
    Ok(ModelMeta {
        architecture: arch.map(str::to_string),
        size_label: info.size_label().map(str::to_string),
        quantization: info.quantization(),
        ctx_train: info.context_length(),
        layers: info.block_count(),
        kv_heads,
        head_dim,
    })
}
