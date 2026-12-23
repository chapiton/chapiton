//! An open file that remembers whether its disk refused to go on. The readers
//! of tags take an error for the end of the file: without this, a share that
//! fails once gives a book without title, chapters or cover.

use std::{
    cell::Cell,
    fs::File,
    io::{self, ErrorKind, Read, Seek, SeekFrom},
    path::Path,
};

pub struct Source {
    file: File,
    refused: Cell<Option<ErrorKind>>,
    /// How many times the disk answers.
    #[cfg(test)]
    pub answers: Cell<usize>,
}

impl Source {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(File::open(path)?.into())
    }

    /// Whether everything that was asked for was read.
    pub fn check(&self) -> io::Result<()> {
        self.refused.get().map_or(Ok(()), |kind| Err(kind.into()))
    }

    #[cfg(not(test))]
    fn ask(&self, buffer: &mut [u8]) -> io::Result<usize> {
        (&self.file).read(buffer)
    }

    #[cfg(test)]
    fn ask(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.answers.get().checked_sub(1).ok_or(ErrorKind::TimedOut)?;
        self.answers.set(left);
        (&self.file).read(buffer)
    }
}

/// What there is at this place, `length` bytes at most.
pub fn read_at(mut file: impl Read + Seek, at: u64, length: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(at))?;
    file.take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Written with the largest part first.
pub fn number(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |number, &byte| number << 8 | u64::from(byte))
}

impl From<File> for Source {
    fn from(file: File) -> Self {
        Self {
            file,
            refused: Cell::default(),
            #[cfg(test)]
            answers: Cell::new(usize::MAX),
        }
    }
}

impl Read for &Source {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // A share that does not answer makes each try wait.
        self.check()?;
        loop {
            match self.ask(buffer) {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    self.refused.set(Some(error.kind()));
                    return Err(error);
                }
                read => return read,
            }
        }
    }
}

impl Seek for &Source {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let moved = (&self.file).seek(to);
        // Only the end is asked to the disk. The rest fails in a crafted file.
        if let (SeekFrom::End(_), Err(error)) = (to, &moved)
            && error.kind() != ErrorKind::InvalidInput
        {
            self.refused.set(Some(error.kind()));
        }
        moved
    }
}
