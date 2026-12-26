use std::fmt;

use crate::identity::{ArtifactId, ArtifactName};

mod sealed {
    pub trait Sealed {}
}

pub trait Layout: sealed::Sealed {
    type Name: Clone + fmt::Debug + Eq;
    const SUFFIX: &'static str;
    const MAX_BYTES: u64 = crate::store::MAX_ARTIFACT_BYTES;

    fn name_part(name: &Self::Name) -> Option<&str>;

    fn name_from_part(part: Option<&str>) -> Option<Self::Name>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Captures {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Looks {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Downloads {}

impl sealed::Sealed for Captures {}
impl sealed::Sealed for Looks {}
impl sealed::Sealed for Downloads {}

fn unnamed(part: Option<&str>) -> Option<()> {
    match part {
        None => Some(()),
        Some(_) => None,
    }
}

impl Layout for Captures {
    type Name = ();
    const SUFFIX: &'static str = "";

    fn name_part((): &()) -> Option<&str> {
        None
    }

    fn name_from_part(part: Option<&str>) -> Option<()> {
        unnamed(part)
    }
}

impl Layout for Looks {
    type Name = ();
    const SUFFIX: &'static str = ".png";

    fn name_part((): &()) -> Option<&str> {
        None
    }

    fn name_from_part(part: Option<&str>) -> Option<()> {
        unnamed(part)
    }
}

impl Layout for Downloads {
    type Name = ArtifactName;
    const MAX_BYTES: u64 = 45 * 1024 * 1024;
    const SUFFIX: &'static str = "";

    fn name_part(name: &ArtifactName) -> Option<&str> {
        Some(name.as_str())
    }

    fn name_from_part(part: Option<&str>) -> Option<ArtifactName> {
        part?.parse().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Owned<N> {
    Artifact(ArtifactId, N),
    Temporary,
}

const TEMPORARY_PREFIX: &str = ".";
const TEMPORARY_SUFFIX: &str = ".tmp";

pub(crate) fn file_name<L: Layout>(id: &ArtifactId, name: &L::Name) -> String {
    match L::name_part(name) {
        Some(part) => format!("{id}-{part}{}", L::SUFFIX),
        None => format!("{id}{}", L::SUFFIX),
    }
}

pub(crate) fn temporary_name(id: &ArtifactId) -> String {
    format!("{TEMPORARY_PREFIX}{id}{TEMPORARY_SUFFIX}")
}

pub(crate) fn owned<L: Layout>(file_name: &str) -> Option<Owned<L::Name>> {
    if let Some(id) = file_name
        .strip_prefix(TEMPORARY_PREFIX)
        .and_then(|rest| rest.strip_suffix(TEMPORARY_SUFFIX))
        && id.parse::<ArtifactId>().is_ok()
    {
        return Some(Owned::Temporary);
    }
    let (id, rest) = file_name
        .strip_suffix(L::SUFFIX)?
        .split_at_checked(ArtifactId::DIGITS)?;
    let id = id.parse().ok()?;
    let part = match rest {
        "" => None,
        named => Some(named.strip_prefix('-')?),
    };
    Some(Owned::Artifact(id, L::name_from_part(part)?))
}

#[cfg(test)]
mod tests {
    use super::{Captures, Downloads, Looks, Owned, owned};

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn each_store_owns_its_artifact_names_and_every_temporary() {
        let id = ID.parse().unwrap();
        let temporary = format!(".{ID}.tmp");
        let look = format!("{ID}.png");
        let download = format!("{ID}-statement-2026-03.csv");
        assert_eq!(Some(Owned::Artifact(id, ())), owned::<Captures>(ID));
        assert_eq!(Some(Owned::Artifact(id, ())), owned::<Looks>(&look));
        assert_eq!(
            Some(Owned::Artifact(
                id,
                "statement-2026-03.csv".parse().unwrap()
            )),
            owned::<Downloads>(&download)
        );
        assert_eq!(Some(Owned::Temporary), owned::<Captures>(&temporary));
        assert_eq!(Some(Owned::Temporary), owned::<Looks>(&temporary));
        assert_eq!(Some(Owned::Temporary), owned::<Downloads>(&temporary));
        let uppercase = ID.to_uppercase();
        for foreign in [
            "unrelated",
            "",
            ".tmp",
            &look,
            &download,
            &format!("{ID}x"),
            &format!(".{ID}.tmp.x"),
            &format!(".{uppercase}.tmp"),
            &uppercase,
        ] {
            assert_eq!(None, owned::<Captures>(foreign), "{foreign}");
        }
        for foreign in [ID, &format!("{ID}.png.png"), &format!("x{ID}.png")] {
            assert_eq!(None, owned::<Looks>(foreign), "{foreign}");
        }
        for foreign in [
            ID,
            &format!("{ID}-"),
            &format!("{ID}-.a"),
            &format!("{ID}x-a"),
            &format!("{ID}-a/b"),
        ] {
            assert_eq!(None, owned::<Downloads>(foreign), "{foreign}");
        }
    }
}
