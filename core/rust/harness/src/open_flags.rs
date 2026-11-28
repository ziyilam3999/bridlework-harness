//! The open(2) flags std exposes no constants for: `O_NOFOLLOW`, `O_NONBLOCK` and `O_DIRECTORY`, one
//! entry per build target, for every module that opens a path without following a link or blocking on a
//! fifo. The values are not the same on every target: Linux arm64 overrides the asm-generic values
//! (`arch/arm64/include/uapi/asm/fcntl.h`: `O_NOFOLLOW` 0100000, `O_DIRECTORY` 040000, where 00400000 is
//! `O_LARGEFILE` and 0200000 is `O_DIRECT`), Linux x86_64 has no override and takes
//! `include/uapi/asm-generic/fcntl.h` (`O_NOFOLLOW` 00400000, `O_DIRECTORY` 0200000, `O_NONBLOCK` 00004000),
//! and macOS spells them in its SDK `sys/fcntl.h` (`O_NOFOLLOW` 0x100, `O_NONBLOCK` 0x4,
//! `O_DIRECTORY` 0x100000). The macOS values are written in hex: `O_NOFOLLOW` is 0x100 there (octal 0o400),
//! and the same digits written as octal, 0o0100, are `O_ASYNC`.
//!
//! A target with no entry fails the build: the build constants below come from one lookup, and the lookup
//! answering `None` panics in a const. Nothing is opened with a guessed value.

/// The three flags of one target, each the value `open(2)` takes on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flags {
    pub(crate) nofollow: i32,
    pub(crate) nonblock: i32,
    pub(crate) directory: i32,
}

const LINUX_X86_64: Flags = Flags { nofollow: 0o400000, nonblock: 0o4000, directory: 0o200000 };
const LINUX_AARCH64: Flags = Flags { nofollow: 0o100000, nonblock: 0o4000, directory: 0o40000 };
const MACOS: Flags = Flags { nofollow: 0x100, nonblock: 0x4, directory: 0x100000 };

/// Are the two strings byte for byte the same. A const fn cannot compare or match on `str`, so the bytes
/// are walked by hand.
const fn same(a: &str, b: &str) -> bool {
    let (x, y) = (a.as_bytes(), b.as_bytes());
    if x.len() != y.len() {
        return false;
    }
    let mut i = 0;
    while i < x.len() {
        if x[i] != y[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The entry of a target, `None` for one the table does not list. macOS has one entry for every arch; Linux
/// has one per arch. A plain const fn, so a unit test can ask for any pair on any host.
pub(crate) const fn lookup(os: &str, arch: &str) -> Option<Flags> {
    if same(os, "linux") {
        if same(arch, "x86_64") {
            Some(LINUX_X86_64)
        } else if same(arch, "aarch64") {
            Some(LINUX_AARCH64)
        } else {
            None
        }
    } else if same(os, "macos") {
        Some(MACOS)
    } else {
        None
    }
}

/// The entry of the build target. A target with no entry fails the build here.
const BUILD: Flags = match lookup(std::env::consts::OS, std::env::consts::ARCH) {
    Some(f) => f,
    None => panic!("no O_NOFOLLOW, O_NONBLOCK and O_DIRECTORY entry for this target: add one to the table in open_flags.rs"),
};

pub(crate) const O_NOFOLLOW: i32 = BUILD.nofollow;
pub(crate) const O_NONBLOCK: i32 = BUILD.nonblock;
pub(crate) const O_DIRECTORY: i32 = BUILD.directory;
/// The pair most opens want: a link fails the open itself, and a fifo does not block it.
pub(crate) const OPEN_NOFOLLOW_NONBLOCK: i32 = O_NOFOLLOW | O_NONBLOCK;

#[cfg(test)]
mod tests {
    use super::*;

    /// The table entry by entry, so a wrong value for a target the tests never run on (linux aarch64) is red
    /// on any host; then the build constants equal the entry of this host. This pins the numbers, it does
    /// not run the open on another target.
    #[test]
    fn the_table_pins_each_platform() {
        let x86_64 = lookup("linux", "x86_64").expect("linux x86_64 is listed");
        assert_eq!(x86_64.nofollow, 0o400000, "linux x86_64 O_NOFOLLOW");
        assert_eq!(x86_64.nonblock, 0o4000, "linux x86_64 O_NONBLOCK");
        assert_eq!(x86_64.directory, 0o200000, "linux x86_64 O_DIRECTORY");

        let aarch64 = lookup("linux", "aarch64").expect("linux aarch64 is listed");
        assert_eq!(aarch64.nofollow, 0o100000, "linux aarch64 O_NOFOLLOW");
        assert_eq!(aarch64.nonblock, 0o4000, "linux aarch64 O_NONBLOCK");
        assert_eq!(aarch64.directory, 0o40000, "linux aarch64 O_DIRECTORY");

        let macos = lookup("macos", "aarch64").expect("macos is listed");
        assert_eq!(macos.nofollow, 0x100, "macos O_NOFOLLOW");
        assert_eq!(macos.nonblock, 0x4, "macos O_NONBLOCK");
        assert_eq!(macos.directory, 0x100000, "macos O_DIRECTORY");

        let host = lookup(std::env::consts::OS, std::env::consts::ARCH).expect("the build target is listed, or the build fails");
        assert_eq!(O_NOFOLLOW, host.nofollow, "the O_NOFOLLOW of this host");
        assert_eq!(O_NONBLOCK, host.nonblock, "the O_NONBLOCK of this host");
        assert_eq!(O_DIRECTORY, host.directory, "the O_DIRECTORY of this host");
        assert_eq!(OPEN_NOFOLLOW_NONBLOCK, O_NOFOLLOW | O_NONBLOCK, "the pair is built from the two flags of this host");
    }

    /// An unlisted target gets no entry from the lookup, on any host. The build constants take the same
    /// lookup and panic on `None`, so such a target fails the build instead of opening without the flags.
    #[test]
    fn an_unlisted_target_has_no_entry() {
        for (os, arch) in [("linux", "riscv64"), ("linux", "arm"), ("linux", "x86"), ("freebsd", "x86_64"), ("", "")] {
            assert!(lookup(os, arch).is_none(), "an entry for {os:?} {arch:?}");
        }
        assert_eq!(lookup("macos", "x86_64"), lookup("macos", "aarch64"), "macos has one entry for both arches");
        assert_eq!(lookup("macos", "x86_64"), Some(MACOS));
        assert_eq!(lookup("macos", "aarch64"), Some(MACOS));
    }
}
