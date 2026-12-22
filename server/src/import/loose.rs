//! Fields that another program may leave out, leave empty, or write with
//! another type. Only what is asked for is kept in memory.

use std::{
    io::{Read, Result as IoResult},
    marker::PhantomData,
};

use serde::{
    Deserialize, Deserializer,
    de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor},
};

/// Of one list.
const MAX_ENTRIES: usize = 20_000;
/// Characters in the longest kind of text.
const LONGEST: usize = 4096;
/// The same in bytes: a character takes 12 at most, as in "\ud83d\ude00".
const LONGEST_BYTES: usize = 12 * (LONGEST + 1);

/// Any value. A list or an object is passed over without being kept.
enum Loose {
    Text(String),
    Number(f64),
    Flag(bool),
    Other,
}

impl<'de> Deserialize<'de> for Loose {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Loose;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("anything")
            }
            fn visit_bool<E>(self, value: bool) -> Result<Loose, E> {
                Ok(Loose::Flag(value))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Loose, E> {
                Ok(Loose::Number(value as f64))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Loose, E> {
                Ok(Loose::Number(value as f64))
            }
            fn visit_f64<E>(self, value: f64) -> Result<Loose, E> {
                Ok(Loose::Number(value))
            }
            fn visit_str<E>(self, value: &str) -> Result<Loose, E> {
                Ok(Loose::Text(value.to_owned()))
            }
            fn visit_unit<E>(self) -> Result<Loose, E> {
                Ok(Loose::Other)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut values: A) -> Result<Loose, A::Error> {
                while values.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Loose::Other)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut values: A) -> Result<Loose, A::Error> {
                while values.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Loose::Other)
            }
        }
        deserializer.deserialize_any(Any)
    }
}

/// A text of at most `MAX` characters. Of a longer one, the beginning is kept
/// to name what is left out because of it.
#[derive(Default)]
pub struct Text<const MAX: usize> {
    pub text: String,
    pub is_cut: bool,
}

impl<'de, const MAX: usize> Deserialize<'de> for Text<MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        const { assert!(MAX <= LONGEST) }
        let text = match Loose::deserialize(deserializer)? {
            Loose::Text(text) => text,
            Loose::Number(number) => number.to_string(),
            Loose::Flag(_) | Loose::Other => String::new(),
        };
        let end = text.char_indices().nth(MAX).map(|(end, _)| end);
        Ok(match end {
            Some(end) => Self { text: format!("{}…", text[..end].trim()), is_cut: true },
            None => Self { text: text.trim().to_owned(), is_cut: false },
        })
    }
}

pub fn number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    Ok(match Loose::deserialize(deserializer)? {
        Loose::Number(number) => number,
        Loose::Text(text) => {
            text.trim().parse().ok().filter(|n: &f64| n.is_finite()).unwrap_or(0.0)
        }
        Loose::Flag(_) | Loose::Other => 0.0,
    })
}

pub fn flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(match Loose::deserialize(deserializer)? {
        Loose::Flag(flag) => flag,
        Loose::Number(number) => number != 0.0,
        Loose::Text(_) | Loose::Other => false,
    })
}

/// `None` is a list that is not there at all. An empty value is an empty list.
pub fn list<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct List<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for List<T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list")
        }
        fn visit_unit<E>(self) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut values: A) -> Result<Vec<T>, A::Error> {
            let mut entries = Vec::new();
            while let Some(entry) = values.next_element::<Option<T>>()? {
                if entries.len() == MAX_ENTRIES {
                    return Err(A::Error::custom("too many entries"));
                }
                entries.extend(entry);
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_any(List(PhantomData)).map(Some)
}

/// Reads JSON without the end of the texts that are longer than any kind of
/// text: the parser has a text in memory as a whole before it gives it.
pub struct Short<R> {
    source: R,
    /// Bytes of the text that is being read. `None` is outside of a text.
    text: Option<usize>,
    /// Bytes that may still belong to a character that begins with "\".
    escape: u8,
    /// The first half of a character was read, as in "\ud83d". Alone it is an
    /// error for the parser.
    half: bool,
    cut: bool,
}

impl<R: Read> Short<R> {
    pub fn new(source: R) -> Self {
        Self { source, text: None, escape: 0, half: false, cut: false }
    }

    fn keeps(&mut self, byte: u8) -> bool {
        let Some(length) = self.text else {
            self.text = (byte == b'"').then_some(0);
            return true;
        };
        self.text = Some(length + 1);
        match (self.escape, byte) {
            (0, b'"') => {
                (self.text, self.half, self.cut) = (None, false, false);
                return true;
            }
            (0, _) => {
                let begins = byte & 0xc0 != 0x80 && !(self.half && byte == b'\\');
                self.cut |= begins && length >= LONGEST_BYTES;
                self.half = false;
                self.escape = if byte == b'\\' { 5 } else { 0 };
            }
            // Only "\u" has more than one byte after it.
            (5, _) => self.escape = if byte == b'u' { 4 } else { 0 },
            (left, _) => {
                self.half = match left {
                    4 => matches!(byte, b'd' | b'D'),
                    3 => self.half && matches!(byte, b'8' | b'9' | b'a' | b'b' | b'A' | b'B'),
                    _ => self.half,
                };
                self.escape = left - 1;
            }
        }
        !self.cut
    }
}

impl<R: Read> Read for Short<R> {
    fn read(&mut self, buffer: &mut [u8]) -> IoResult<usize> {
        loop {
            let size = self.source.read(buffer)?;
            let mut kept = 0;
            for at in 0..size {
                let byte = buffer[at];
                if self.keeps(byte) {
                    buffer[kept] = byte;
                    kept += 1;
                }
            }
            // Zero would say that this is the end.
            if kept > 0 || size == 0 {
                return Ok(kept);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Entry {
        long: Text<LONGEST>,
        next: Text<4>,
    }

    /// Wherever it is cut, the parser understands what is left.
    #[test]
    fn the_end_of_a_long_text_is_not_read() {
        for piece in [
            "a",
            "é",
            "語",
            "😀",
            r"\u00e9",
            r"\ud83d\ude00",
            r"\\",
            r#"\""#,
            r"\\\ud83d\ude00",
            " ",
        ] {
            for before in 0..12 {
                let long = "x".repeat(before) + &piece.repeat(4 * LONGEST_BYTES / piece.len());
                let json = format!(r#"{{"long":"{long}","next":"{piece}","{long}":1}}"#);
                let mut read = Vec::new();
                Short::new(json.as_bytes()).read_to_end(&mut read).unwrap();
                assert!(read.len() < 2 * LONGEST_BYTES + 100, "{piece} {before} {}", read.len());
                let entry: Entry = serde_json::from_slice(&read).unwrap();
                let next: String = serde_json::from_str(&format!("\"{piece}\"")).unwrap();
                assert!(entry.long.is_cut && !entry.next.is_cut);
                assert_eq!(entry.next.text, next.trim());
            }
        }
    }

    #[test]
    fn what_is_short_enough_is_read_as_it_is() {
        // Half a character is a mistake that only matters in a text that is kept.
        for piece in ["é", r"\ud83d\ude00", r"\ud83d", r#"\"\\"#] {
            let long = piece.repeat(LONGEST_BYTES / piece.len());
            let json = format!(r#"[{{"a\"":"{long}"}},"",{{"{piece}":[1,"{long}"]}}]"#);
            let mut read = String::new();
            Short::new(json.as_bytes()).read_to_string(&mut read).unwrap();
            assert_eq!(read, json);
        }
    }
}
