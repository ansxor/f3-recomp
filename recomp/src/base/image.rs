use std::sync::Arc;

use super::error::hex_alt;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Image {
    pub base: u32,
    pub bytes: Arc<[u8]>,
}

impl Image {
    pub fn new(base: u32, bytes: impl Into<Arc<[u8]>>) -> Image {
        Image {
            base,
            bytes: bytes.into(),
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn contains_range(&self, pc: u32, length: u32) -> bool {
        let len = self.bytes.len() as u64;
        let length = u64::from(length);
        length <= len && pc >= self.base && u64::from(pc - self.base) <= len - length
    }

    pub fn contains(&self, pc: u32) -> bool {
        self.contains_range(pc, 1)
    }

    fn array<const N: usize>(&self, pc: u32) -> [u8; N] {
        if !self.contains_range(pc, N as u32) {
            panic!(
                "image: read of {N} bytes at {} outside image",
                hex_alt(i64::from(pc))
            );
        }
        let offset = (pc - self.base) as usize;
        self.bytes[offset..offset + N].try_into().unwrap()
    }

    pub fn u8(&self, pc: u32) -> u32 {
        u32::from(u8::from_be_bytes(self.array(pc)))
    }

    pub fn s8(&self, pc: u32) -> i32 {
        i32::from(i8::from_be_bytes(self.array(pc)))
    }

    pub fn u16(&self, pc: u32) -> u32 {
        u32::from(u16::from_be_bytes(self.array(pc)))
    }

    pub fn s16(&self, pc: u32) -> i32 {
        i32::from(i16::from_be_bytes(self.array(pc)))
    }

    pub fn u32(&self, pc: u32) -> u32 {
        u32::from_be_bytes(self.array(pc))
    }

    pub fn s32(&self, pc: u32) -> i32 {
        i32::from_be_bytes(self.array(pc))
    }

    pub fn slice(&self, pc: u32, length: usize) -> Image {
        if !u32::try_from(length).is_ok_and(|length| self.contains_range(pc, length)) {
            panic!(
                "image: read of {length} bytes at {} outside image",
                hex_alt(i64::from(pc))
            );
        }
        let offset = (pc - self.base) as usize;
        Image::new(pc, &self.bytes[offset..offset + length])
    }

    pub fn crc32(&self) -> u32 {
        crc32fast::hash(&self.bytes)
    }
}
