//! A long list of files, always in order: a folder comes right before all that is in it. A computer
//! has many hundred thousand of them, so this is a plain row, and not a tree or a table.
use crate::snapshot::Entry;
use rayon::prelude::*;
use serde::de::{Error, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::path::{Path, PathBuf, is_separator};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listing(Vec<(PathBuf, Entry)>);

/// What is new or not the same as before, with what it was.
pub type Different<'a> = (&'a PathBuf, &'a Entry, Option<&'a Entry>);

/// The same order that the standard library has for paths, but many times as fast. It takes them
/// apart, and they are long and start the same.
pub fn order(a: &Path, b: &Path) -> Ordering {
    let mut a = a.as_os_str().as_encoded_bytes();
    let mut b = b.as_os_str().as_encoded_bytes();
    // What is in a folder comes before its neighbours, as in `a/b` and `a.txt`.
    let rank = |byte: &u8| match byte.is_ascii() && is_separator(*byte as char) {
        true => 0,
        false => *byte,
    };
    loop {
        let same = shared(a, b);
        (a, b) = (&a[same..], &b[same..]);
        match (a.first().map(rank), b.first().map(rank)) {
            // On Windows there are two ways to write the same one.
            (Some(0), Some(0)) => (a, b) = (&a[1..], &b[1..]),
            (one, other) => return one.cmp(&other),
        }
    }
}

/// How many bytes are the same at the start.
fn shared(a: &[u8], b: &[u8]) -> usize {
    const MANY: usize = 16;
    let chunks = a.as_chunks::<MANY>().0.iter().zip(b.as_chunks::<MANY>().0);
    let start = chunks.take_while(|(a, b)| a == b).count() * MANY;
    let rest = a[start..].iter().zip(&b[start..]);
    start + rest.take_while(|(a, b)| a == b).count()
}

impl Listing {
    pub fn new(mut entries: Vec<(PathBuf, Entry)>) -> Listing {
        // They nearly always are in order already.
        if !entries.is_sorted_by(|a, b| order(&a.0, &b.0) == Ordering::Less) {
            entries.par_sort_by(|a, b| order(&a.0, &b.0));
            entries.dedup_by(|a, b| a.0 == b.0);
        }
        Listing(entries)
    }

    fn find(&self, path: &Path) -> Result<usize, usize> {
        self.0.binary_search_by(|(there, _)| order(there, path))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, path: &Path) -> Option<&Entry> {
        self.find(path).ok().map(|at| &self.0[at].1)
    }

    pub fn contains_key(&self, path: &Path) -> bool {
        self.find(path).is_ok()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, (PathBuf, Entry)> {
        self.0.iter()
    }

    pub fn par_iter(&self) -> rayon::slice::Iter<'_, (PathBuf, Entry)> {
        self.0.par_iter()
    }

    /// This folder or file, and all that is in it.
    pub fn below(&self, folder: &Path) -> &[(PathBuf, Entry)] {
        let start = self.find(folder).unwrap_or_else(|at| at);
        let rest = &self.0[start..];
        &rest[..rest.partition_point(|(path, _)| path.starts_with(folder))]
    }

    /// Goes through both once. Returns what is gone, and then what is new or different.
    pub fn compare<'a>(
        old: &'a Listing,
        new: &'a Listing,
    ) -> (Vec<&'a (PathBuf, Entry)>, Vec<Different<'a>>) {
        let (mut gone, mut different) = (Vec::new(), Vec::new());
        let mut before = old.0.iter().peekable();
        for (path, entry) in &new.0 {
            while let Some(earlier) = before.next_if(|(old, _)| order(old, path).is_lt()) {
                gone.push(earlier);
            }
            match before.next_if(|(old, _)| order(old, path).is_eq()) {
                Some((_, was)) if was == entry => {}
                Some((_, was)) => different.push((path, entry, Some(was))),
                None => different.push((path, entry, None)),
            }
        }
        gone.extend(before);
        (gone, different)
    }
}

#[cfg(test)]
impl Listing {
    pub fn remove(&mut self, path: &Path) -> Option<Entry> {
        let at = self.find(path).ok()?;
        Some(self.0.remove(at).1)
    }

    pub fn get_mut(&mut self, path: &Path) -> Option<&mut Entry> {
        let at = self.find(path).ok()?;
        Some(&mut self.0[at].1)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&PathBuf, &mut Entry) -> bool) {
        self.0.retain_mut(|(path, entry)| keep(path, entry));
    }
}

impl FromIterator<(PathBuf, Entry)> for Listing {
    fn from_iter<T: IntoIterator<Item = (PathBuf, Entry)>>(all: T) -> Listing {
        Listing::new(all.into_iter().collect())
    }
}

impl IntoIterator for Listing {
    type Item = (PathBuf, Entry);
    type IntoIter = std::vec::IntoIter<(PathBuf, Entry)>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl std::ops::Index<&PathBuf> for Listing {
    type Output = Entry;
    fn index(&self, path: &PathBuf) -> &Entry {
        self.get(path).expect("it isn't listed")
    }
}

/// Neighbours start the same, so only the rest of each path is saved, and how much it shares with
/// the one before. That makes it a quarter of the size.
impl Serialize for Listing {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let mut last = "";
        let parts = self.0.iter().map(|(path, entry)| {
            // Names that aren't text never get in here.
            let text = path.to_str().unwrap_or_default();
            let mut same = shared(last.as_bytes(), text.as_bytes());
            while !text.is_char_boundary(same) {
                same -= 1;
            }
            last = text;
            (same as u32, &text[same..], entry)
        });
        to.collect_seq(parts)
    }
}

impl<'de> Deserialize<'de> for Listing {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Listing, D::Error> {
        struct Parts;
        impl<'de> Visitor<'de> for Parts {
            type Value = Listing;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a list of files")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut parts: A) -> Result<Listing, A::Error> {
                // No more at first, because a damaged file could ask for any number.
                let mut entries = Vec::with_capacity(parts.size_hint().unwrap_or(0).min(1 << 20));
                let mut last = String::new();
                while let Some((same, rest, entry)) = parts.next_element::<(u32, &str, Entry)>()? {
                    let start = last.get(..same as usize);
                    let start = start.ok_or_else(|| A::Error::custom("a path is damaged"))?;
                    let mut path = String::with_capacity(start.len() + rest.len());
                    path.push_str(start);
                    path.push_str(rest);
                    last.truncate(same as usize);
                    last.push_str(rest);
                    entries.push((PathBuf::from(path), entry));
                }
                Ok(Listing::new(entries))
            }
        }
        from.deserialize_seq(Parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::Kind;

    /// Names that are easy to get in the wrong order.
    fn paths() -> Vec<PathBuf> {
        let names = [
            "a",
            "a.txt",
            "a b",
            "a-",
            "A",
            "ab",
            "é",
            "éa",
            "雪",
            "z",
            "a\u{1}",
            "node_modules",
            "a-very-long-name-that-goes-over-one-chunk",
            "a-very-long-name-that-goes-over-one-chunks",
        ];
        let start = if cfg!(windows) { "C:\\" } else { "/" };
        let mut all = vec![PathBuf::from(start)];
        for one in names {
            for two in names {
                let folder = Path::new(start).join(one);
                all.extend([folder.join(two), folder.join(two).join(one), folder]);
            }
        }
        all
    }

    fn entry(size: u64) -> Entry {
        Entry {
            kind: Kind::File,
            size,
            modified_ms: 1,
        }
    }

    fn listing(all: &[PathBuf]) -> Listing {
        all.iter().map(|path| (path.clone(), entry(1))).collect()
    }

    #[test]
    fn the_order_is_that_of_the_standard_library() {
        let all = paths();
        for a in &all {
            for b in &all {
                assert_eq!(order(a, b), a.cmp(b), "{a:?} {b:?}");
            }
        }
    }

    /// A settings file is `C:\\Users\\me\\.config/fish/config.fish` for us.
    #[test]
    #[cfg(windows)]
    fn both_ways_to_write_a_path_are_the_same() {
        let other = |path: &PathBuf| -> Vec<PathBuf> {
            let text = path.to_str().unwrap();
            let last = text.rsplit_once('\\').unwrap();
            [text.replace('\\', "/"), format!("{}/{}", last.0, last.1)]
                .map(PathBuf::from)
                .into()
        };
        let all = paths();
        let listing = listing(&all);
        for path in &all {
            for same in other(path) {
                assert_eq!(listing.get(&same), Some(&entry(1)), "{same:?}");
            }
        }
        for (a, b) in all.iter().zip(all.iter().rev()) {
            for a_too in other(a) {
                assert_eq!(order(&a_too, b), a_too.cmp(b), "{a_too:?} {b:?}");
                assert_eq!(order(b, &a_too), b.cmp(&a_too), "{a_too:?} {b:?}");
            }
        }
    }

    #[test]
    fn it_is_in_order_and_has_each_path_once() {
        let mut expected = paths();
        let listing = listing(&expected);
        expected.sort();
        expected.dedup();
        assert!(listing.iter().map(|(path, _)| path).eq(&expected));
        for path in &expected {
            assert_eq!(listing.get(path), Some(&entry(1)));
            let below = listing.below(path).iter().map(|(path, _)| path);
            let is_below = |other: &&PathBuf| other.starts_with(path);
            assert!(below.eq(expected.iter().filter(is_below)), "{path:?}");
        }
        assert!(listing.get(Path::new("nothing")).is_none());
        assert!(listing.below(Path::new("nothing")).is_empty());
    }

    #[test]
    fn it_comes_back_from_the_disk_as_it_was() {
        for listing in [listing(&paths()), Listing::default()] {
            let bytes = postcard::to_stdvec(&listing).unwrap();
            assert_eq!(postcard::from_bytes::<Listing>(&bytes).unwrap(), listing);
            // Half of it is an error, and not a crash.
            if !listing.is_empty() {
                assert!(postcard::from_bytes::<Listing>(&bytes[..bytes.len() / 2]).is_err());
            }
        }
        // It says that this path shares three bytes with the one before, and there is none.
        let damaged = postcard::to_stdvec(&[(3u32, "a", entry(1))][..]).unwrap();
        assert!(postcard::from_bytes::<Listing>(&damaged).is_err());
    }

    #[test]
    fn every_difference_is_found() {
        let mut all = paths();
        all.sort();
        all.dedup();
        for step in [2, 3, 5, 7] {
            let some = |rest: usize| -> Vec<PathBuf> {
                let picked = all.iter().enumerate().filter(|(at, _)| at % step != rest);
                picked.map(|(_, path)| path.clone()).collect()
            };
            let (old, mut new) = (listing(&some(0)), listing(&some(1)));
            let touched = new.iter().nth(step).unwrap().0.clone();
            new.get_mut(&touched).unwrap().size = 9;

            let (gone, different) = Listing::compare(&old, &new);
            let is_gone = |(path, _): &&(PathBuf, Entry)| !new.contains_key(path);
            assert!(gone.into_iter().eq(old.iter().filter(is_gone)));
            let expected = new.iter().filter_map(|(path, entry)| {
                let was = old.get(path);
                (was != Some(entry)).then_some((path, entry, was))
            });
            assert!(different.into_iter().eq(expected));
        }
        let (all, none) = (listing(&all), Listing::default());
        assert_eq!(Listing::compare(&all, &none).0.len(), all.len());
        assert_eq!(Listing::compare(&none, &all).1.len(), all.len());
    }
}
