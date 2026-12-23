//! How many comments a FLAC, an Opus or a Vorbis file has. They are the tags of these formats, and
//! their reader keeps every one: a few MB may hold a million of them.

/// Some programs write three of them for each chapter.
pub const MAX_COMMENTS: u32 = 5000;
/// What to read of a file, or of its comments, to know how many there are.
pub const START: u64 = 64 * 1024;

/// The name of the program that wrote them comes first, then their number. `None` if it is not
/// there.
pub fn count(comments: &[u8]) -> Option<u32> {
    let number = |at: usize| Some(u32::from_le_bytes(*comments.get(at..)?.first_chunk()?));
    number(4 + number(0)? as usize)
}

/// The same from the start of an Ogg file, whose second packet has the comments after a `name` of
/// so many letters. A packet may be cut in several pages, and its end may be further.
pub fn count_in_ogg(file: &[u8], name: usize) -> Option<u32> {
    let (mut at, mut packet, mut comments) = (0, 0, Vec::new());
    while packet < 2
        && let Some(pieces) = pieces(file, at)
    {
        at += 27 + pieces.len();
        for &length in pieces {
            let end = at + usize::from(length);
            if packet == 1 {
                comments.extend(file.get(at..end).unwrap_or_default());
            }
            at = end;
            // A shorter piece is the last one of its packet.
            packet += usize::from(length < 255);
        }
    }
    self::count(comments.get(name..)?)
}

/// The lengths of the pieces of packets that are in the page that starts there.
fn pieces(file: &[u8], at: usize) -> Option<&[u8]> {
    let page = file.get(at..).filter(|page| page.starts_with(b"OggS"))?;
    page.get(27..27 + usize::from(*page.get(26)?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn where_the_number_is() {
        let comments = |program: usize, count: u32| {
            let program = vec![b'x'; program];
            [&(program.len() as u32).to_le_bytes()[..], &program, &count.to_le_bytes()].concat()
        };
        let ogg = |packets: &[&[u8]], page: usize| {
            let pieces: Vec<_> = packets
                .iter()
                .flat_map(|packet| {
                    // A packet that fills its last piece has an empty one after it.
                    let count = packet.len() / 255 + 1;
                    (0..count).map(|at| &packet[at * 255..packet.len().min(at * 255 + 255)])
                })
                .collect();
            let pages = pieces.chunks(page).map(|pieces| {
                let lengths: Vec<u8> = pieces.iter().map(|piece| piece.len() as u8).collect();
                let head = [&b"OggS"[..], &[0; 22], &[lengths.len() as u8]].concat();
                [head, lengths, pieces.concat()].concat()
            });
            pages.collect::<Vec<_>>().concat()
        };
        for program in [0, 6, 236, 300, 3000] {
            let comments = comments(program, 70_000);
            assert_eq!(count(&comments), Some(70_000));
            assert_eq!(count(&comments[..comments.len() - 1]), None);
            for first in [19, 255, 600] {
                let packet = [b"OpusTags", &comments[..], &[1; 2000]].concat();
                for page in [1, 2, 255] {
                    let file = ogg(&[&vec![b'h'; first], &packet, b"end"], page);
                    // Once its piece is there, the file may end anywhere: in a piece, in the head
                    // of a page or between two of them.
                    let found: Vec<_> =
                        (0..=file.len()).map(|length| count_in_ogg(&file[..length], 8)).collect();
                    let least = file.len() - 1500;
                    let is_right = |found: &Option<u32>| *found == Some(70_000);
                    assert!(found[least..].iter().all(is_right), "{program}, {first}, {page}");
                    assert!(found.iter().all(|found| found.is_none() || is_right(found)));
                }
            }
        }
        // The name of a program that is as long as four GB.
        assert_eq!(count(&[0xff; 100]), None);
        assert_eq!(count_in_ogg(b"RIFF", 8), None);
    }
}
