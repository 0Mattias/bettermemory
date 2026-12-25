//! `verify_candidates.py`: the candidate logic path verification stands
//! on. Unit 1 (`validate`) holds the module's constants and the
//! validation of one candidate spelling, the leaves that need nothing
//! from the machine. Unit 2 (`patterns`) holds `_BACKTICK_RE`, `_BARE_RE`
//! and `_DOMAIN_ROUTE_RE` as hand matchers with `finditer` semantics. Unit
//! 3 (`scan`) holds `_normalize_for_compare`, `_scan_candidates` and
//! `_extract_candidates` without its memo, with the home directory an
//! argument. Unit 4 (`keys`) holds the claim keys (`_claim_key`,
//! `_ClaimKeys`) and the reads of the home directory and the disk
//! (`_is_under_home`, `_home_ignores_case`, `_is_multi_segment_routelike`,
//! `_path_exists`) over the file-system trait, on POSIX. The body parse
//! memo is a later unit (native/README.md, "Path candidates").
//!
//! Text is code points (`&[u32]`), as a Python `str` is: a body may hold
//! a lone surrogate, and every length and index here counts code points.

pub mod keys;
pub mod patterns;
pub mod scan;
pub mod validate;

/// `_MAX_PATHS_PER_BODY`.
pub const MAX_PATHS_PER_BODY: usize = 8;
/// `_MAX_PATH_LENGTH`.
pub const MAX_PATH_LENGTH: usize = 512;
/// `_MAX_BODY_SCAN_BYTES`: a count of code points, despite its name.
pub const MAX_BODY_SCAN_BYTES: usize = 32 * 1024;
/// `_MAX_ANCHOR_CITATIONS`.
pub const MAX_ANCHOR_CITATIONS: usize = 24;
/// `_MAX_ANCHORED_CITATION_STATS`.
pub const MAX_ANCHORED_CITATION_STATS: usize = MAX_ANCHOR_CITATIONS;
/// `BODY_PARSE_ENTRIES`.
pub const BODY_PARSE_ENTRIES: usize = 4096;
/// `_TRAILING_PUNCT`.
pub const TRAILING_PUNCT: &str = ".,;:!?)>]}\"'";

/// `_WELLKNOWN_ROUTE_SEGMENTS`.
pub const WELLKNOWN_ROUTE_SEGMENTS: [&str; 9] = [
    "robots.txt",
    "favicon.ico",
    "sitemap.xml",
    "openapi.json",
    "index.html",
    "manifest.json",
    "humans.txt",
    "security.txt",
    "ads.txt",
];

/// `_PLACEHOLDER_PATHS`.
pub const PLACEHOLDER_PATHS: [&str; 8] = [
    "/etc/foo",
    "/etc/bar",
    "/etc/baz",
    "/foo",
    "/foo/bar",
    "/foo/baz",
    "/foo/bar/baz",
    "/path/to",
];

/// `_PLACEHOLDER_PREFIXES`, in the reference's order.
pub const PLACEHOLDER_PREFIXES: [&str; 2] = ["/path/to/", "~/path/to/"];

/// `_CHECKABLE_CITATION_EXTENSIONS`.
pub const CHECKABLE_CITATION_EXTENSIONS: [&str; 121] = [
    "py",
    "pyi",
    "ts",
    "tsx",
    "js",
    "jsx",
    "rs",
    "go",
    "rb",
    "java",
    "kt",
    "swift",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
    "cs",
    "php",
    "lua",
    "sh",
    "sql",
    "vue",
    "svelte",
    "ipynb",
    "mjs",
    "cjs",
    "mts",
    "cts",
    "r",
    "m",
    "mm",
    "cxx",
    "hxx",
    "d",
    "ex",
    "exs",
    "erl",
    "hrl",
    "hs",
    "scala",
    "sc",
    "dart",
    "jl",
    "zig",
    "clj",
    "cljs",
    "ml",
    "mli",
    "fs",
    "groovy",
    "pl",
    "pm",
    "f90",
    "asm",
    "s",
    "pyx",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "bat",
    "cmd",
    "sol",
    "astro",
    "cu",
    "wgsl",
    "glsl",
    "toml",
    "yaml",
    "yml",
    "json",
    "ini",
    "cfg",
    "conf",
    "env",
    "lock",
    "xml",
    "csv",
    "proto",
    "tf",
    "nix",
    "gradle",
    "plist",
    "service",
    "mod",
    "graphql",
    "gql",
    "prisma",
    "cmake",
    "mk",
    "bzl",
    "sbt",
    "hcl",
    "tfvars",
    "properties",
    "parquet",
    "jsonl",
    "tsv",
    "csproj",
    "sln",
    "md",
    "mdx",
    "rst",
    "txt",
    "html",
    "css",
    "scss",
    "sass",
    "less",
    "log",
    "adoc",
    "tex",
    "svg",
    "png",
    "jpg",
    "jpeg",
    "gif",
    "webp",
    "ico",
    "pdf",
];
/// `_EXTENSIONLESS_FILES`: file names without an extension that name a
/// file wherever they stand.
pub const EXTENSIONLESS_FILES: [&str; 14] = [
    "Makefile",
    "makefile",
    "GNUmakefile",
    "Dockerfile",
    "Containerfile",
    "Justfile",
    "justfile",
    "Jenkinsfile",
    "Vagrantfile",
    "Procfile",
    "Gemfile",
    "Rakefile",
    "Brewfile",
    "Caddyfile",
];
