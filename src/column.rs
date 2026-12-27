//! A row of numbers that is either in memory, or read straight from the saved file. Of a file
//! only the parts that are looked at take memory, so a list with millions of names opens at once.

use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use memmap2::Mmap;

/// Plain numbers: any bytes from a file are a valid value.
pub trait Number: Copy + 'static {}
impl Number for u8 {}
impl Number for u32 {}
impl Number for u64 {}

const ALIGN: usize = 8;

#[derive(Clone)]
pub enum Column<T: Number> {
    Memory(Vec<T>),
    File { file: Arc<Mmap>, at: usize, len: usize, of: PhantomData<T> },
}

impl<T: Number> Default for Column<T> {
    fn default() -> Self {
        Column::Memory(Vec::new())
    }
}

fn bytes_of<T: Number>(values: &[T]) -> &[u8] {
    // SAFETY: a `Number` has no padding, and every address is good enough for bytes.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

impl<T: Number> Deref for Column<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        match self {
            Column::Memory(v) => v,
            // SAFETY: `read` checked that the values are inside the file and at an aligned place.
            Column::File { file, at, len, .. } => unsafe { std::slice::from_raw_parts(file.as_ptr().add(*at).cast(), *len) },
        }
    }
}

impl<T: Number> Column<T> {
    /// To change it, it has to be in memory.
    pub fn edit(&mut self) -> &mut Vec<T> {
        if let Column::File { .. } = self {
            *self = Column::Memory(self.to_vec());
        }
        match self {
            Column::Memory(v) => v,
            Column::File { .. } => unreachable!("just copied"),
        }
    }

    pub fn write(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        let bytes = bytes_of(self);
        out.write_all(&(self.len() as u64).to_le_bytes())?;
        out.write_all(bytes)?;
        out.write_all(&[0; ALIGN][..bytes.len().next_multiple_of(ALIGN) - bytes.len()])
    }

    /// Takes the next column from `file`; `None` when the file is shorter than it says.
    pub fn read(file: &Arc<Mmap>, at: &mut usize) -> Option<Column<T>> {
        let start = at.checked_add(ALIGN)?;
        let len = u64::from_le_bytes(file.get(*at..start)?.try_into().ok()?) as usize;
        let end = start.checked_add(len.checked_mul(size_of::<T>())?.checked_next_multiple_of(ALIGN)?)?;
        if end > file.len() || !start.is_multiple_of(ALIGN) {
            return None;
        }
        *at = end;
        Some(Column::File { file: file.clone(), at: start, len, of: PhantomData })
    }
}
