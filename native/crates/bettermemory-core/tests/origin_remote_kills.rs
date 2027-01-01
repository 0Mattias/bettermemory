//! Addresses a plausible wrong `urlparse` or `one_spelling` answers
//! otherwise: tab and newline kept in a URL, a bracketed IPv4 host allowed,
//! a zone lowered, NFKC unchecked, a hostname lowered without the final
//! sigma, the params split on every scheme, the port read, the vendor
//! prefix stripped on every host, scheme or count of names. Each answer was
//! taken from the reference (CPython 3.13.13).

use bettermemory_core::origin_remote::{hostname, one_spelling, urlparse, UrlError};

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(u32::from).collect()
}

fn said(v: &[u32]) -> String {
    v.iter().map(|&c| char::from_u32(c).unwrap()).collect()
}

/// The host and the path of a URL, None where it is refused.
fn check(url: &str, want: Option<(&str, &str)>) {
    let got = urlparse(&cps(url)).ok().map(|p| {
        let host = hostname(&p.netloc).unwrap_or_default();
        (said(&host), said(&p.path))
    });
    let want = want.map(|(h, p)| (h.to_owned(), p.to_owned()));
    assert_eq!(got, want, "{url:?}");
}

#[test]
fn the_url_form() {
    check("https://gi\tthub.com/o/n", Some(("github.com", "/o/n")));
    check("https://h/o/n\u{0}", Some(("h", "/o/n\u{0}")));
    check("HTTPS://h/o/n", Some(("h", "/o/n")));
    check("https://h/o/n;p", Some(("h", "/o/n")));
    check("ssh://h/o/n;p", Some(("h", "/o/n;p")));
    check("https://h:99999/o/n", Some(("h", "/o/n")));
    check("https://h/a/b/c", Some(("h", "/a/b/c")));
    check("https://h/o/n?x#y", Some(("h", "/o/n")));
    check("https://h#/o/n", Some(("h", "")));
    check("https://h//o/n", Some(("h", "//o/n")));
    check(
        "https://\u{3a3}\u{391}.com/o/n",
        Some(("\u{3c3}\u{3b1}.com", "/o/n")),
    );
    check("https://\u{130}.com/o/n", Some(("i\u{307}.com", "/o/n")));
    check("https://a\u{2100}b/o/n", None);
}

#[test]
fn bracketed_hosts() {
    check("https://[1.2.3.4]/o/n", None);
    check("https://[fe80::1%Eth0]/o/n", Some(("fe80::1%Eth0", "/o/n")));
    check("https://[FE80::1]/o/n", Some(("fe80::1", "/o/n")));
    check("https://[::1]x/o/n", None);
    check("https://u[x]@h/o/n", None);
    check("https://[v1.x]/o/n", Some(("v1.x", "/o/n")));
    check("https://[v.x]/o/n", None);
    check("https://[::1.2.3.04]/o/n", None);
    check(
        "https://[1:2:3:4:5:6:7::]/o/n",
        Some(("1:2:3:4:5:6:7::", "/o/n")),
    );
    check("https://[::1:2:3:4:5:6:7:8]/o/n", None);
    let kind = |u: &str| urlparse(&cps(u)).err();
    assert_eq!(kind("https://[1.2.3.4]/"), Some(UrlError::Ipv4));
    assert_eq!(kind("https://[v.x]/"), Some(UrlError::Future));
    assert_eq!(kind("https://[::1/"), Some(UrlError::Ipv6));
    assert_eq!(kind("https://[x]/"), Some(UrlError::Address));
    assert_eq!(kind("https://a\u{2100}b/"), Some(UrlError::Nfkc));
    check("https://[v1.]/o/n", None);
    assert_eq!(kind("https://[v1.]/"), Some(UrlError::Future));
    check("https://[::1%a%b]/o/n", None);
    assert_eq!(kind("https://[::1%a%b]/"), Some(UrlError::Address));
    check("https://a\u{fe13}b/o/n", None);
    check("https://a\u{ff1a}b/o/n", None);
    assert_eq!(kind("https://a\u{fe13}b/"), Some(UrlError::Nfkc));
    assert_eq!(kind("https://a\u{ff1a}b/"), Some(UrlError::Nfkc));
}

#[test]
fn leading_space_is_stripped() {
    let p = urlparse(&cps(" https://h/o")).unwrap();
    assert_eq!(p.scheme, cps("https"));
    assert_eq!(p.netloc, cps("h"));
    assert_eq!(p.path, cps("/o"));
}

#[test]
fn vendor_shapes() {
    let named = |host: &str, path: &str, web: bool| {
        let (h, p) = one_spelling(&cps(host), &cps(path), web);
        format!("{}/{}", said(&h), said(&p))
    };
    assert_eq!(
        named("gitlab.com", "scm/team/proj", true),
        "gitlab.com/scm/team/proj"
    );
    assert_eq!(
        named("bitbucket.x", "scm/proj", true),
        "bitbucket.x/scm/proj"
    );
    assert_eq!(named("bitbucket.x", "scm/t/p", true), "bitbucket.x/t/p");
    assert_eq!(
        named("bitbucket.x", "scm/t/p", false),
        "bitbucket.x/scm/t/p"
    );
    assert_eq!(named("gerrit.x", "a/t/p", true), "gerrit.x/t/p");
    assert_eq!(named("ssh.github.com", "o/n", false), "github.com/o/n");
    for (host, path) in [
        ("ssh.dev.azure.com", "v3/org/proj/repo"),
        ("vs-ssh.visualstudio.com", "v3/org/proj/repo"),
        ("dev.azure.com", "org/proj/_git/repo"),
        ("org.visualstudio.com", "proj/_git/repo"),
        ("org.visualstudio.com", "defaultcollection/proj/_git/repo"),
    ] {
        assert_eq!(named(host, path, true), "dev.azure.com/org/proj/repo");
    }
    assert_eq!(
        named("vs-ssh.visualstudio.com", "proj/_git/repo", true),
        "vs-ssh.visualstudio.com/proj/_git/repo"
    );
}
