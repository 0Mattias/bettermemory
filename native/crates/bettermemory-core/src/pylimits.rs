//! The C recursion limit of the host's CPython 3.13.13 build, the one
//! constant every depth bound measured against it is written from.
//!
//! CPython 3.13 counts the nesting of C calls that recurse (the JSON
//! decoder and encoder, `repr` and `str()` of a container, `ast2obj`)
//! against `Py_C_RECURSION_LIMIT` and raises RecursionError past it. The
//! limit is set when the interpreter is built, by platform
//! (`Include/cpython/pystate.h`): 10,000 on a release build for Linux and
//! macOS, 3,000 on Windows x64 and 1,000 on Windows arm64. The header's
//! other arms (500 for a debug build, 800 on s390x, 3,000 on Android,
//! 4,000 under the address sanitizer, 5,000 on wasi) are not targets of
//! this crate, and the `cfg` arms below do not name them. A caller's own C
//! frames use part of the limit,
//! so each site's bound is this limit less the frames its call path holds
//! when it starts, an offset measured at the site and written there:
//! `json::MAX_DEPTH`, `machine::STR_MAX_DEPTH`, `capture::STR_DEPTH_TOP`
//! and `capture::STR_DEPTH_FILES`. Python 3.14 removed this limit (it
//! guards the C stack instead); the bounds are 3.13.13's, as the build
//! pins it.

/// `Py_C_RECURSION_LIMIT` of CPython 3.13 on Windows arm64.
#[cfg(all(windows, target_arch = "aarch64"))]
pub const C_RECURSION_LIMIT: u32 = 1000;
/// `Py_C_RECURSION_LIMIT` of CPython 3.13 on Windows other than arm64.
#[cfg(all(windows, not(target_arch = "aarch64")))]
pub const C_RECURSION_LIMIT: u32 = 3000;
/// `Py_C_RECURSION_LIMIT` of CPython 3.13's release build on Linux and
/// macOS (the header's default arm).
#[cfg(not(windows))]
pub const C_RECURSION_LIMIT: u32 = 10_000;

/// [`C_RECURSION_LIMIT`] less `offset`, as a `usize` for a depth bound.
#[must_use]
pub const fn below_c_limit(offset: usize) -> usize {
    C_RECURSION_LIMIT as usize - offset
}
