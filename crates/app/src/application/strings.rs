//! Screen text from core's catalog (`Core::catalog`), for one locale with English underneath.

use std::collections::HashMap;

use foxy_core::{Core, i18n};

#[derive(Clone, Debug)]
pub struct Strings {
    pub locale: String,
    map: HashMap<String, String>,
}

/// `id = value` messages of a Fluent catalog and their attributes (`    .connected = …` under `id` becomes
/// `id.connected`). A value with an open `{` (a select expression) goes on over the indented lines that follow.
fn lines(catalog: &str) -> impl Iterator<Item = (String, String)> + '_ {
    let depth = |s: &str| s.matches('{').count() as i32 - s.matches('}').count() as i32;
    let mut out: Vec<(String, String)> = Vec::new();
    let mut last = String::new();
    for l in catalog.lines() {
        if let Some((_, v)) = out.last_mut().filter(|(_, v)| depth(v) > 0) {
            v.push('\n');
            v.push_str(l.trim());
            continue;
        }
        if l.starts_with(['#', '-']) {
            continue;
        }
        let Some((k, v)) = l.split_once(" = ") else { continue };
        let k = k.trim();
        if l.starts_with(' ') {
            if let Some(a) = k.strip_prefix('.').filter(|_| !last.is_empty()) {
                out.push((format!("{last}.{a}"), v.trim().to_string()));
            }
            continue;
        }
        last = k.to_string();
        out.push((last.clone(), v.trim().to_string()));
    }
    out.into_iter()
}

/// A count with Persian / Arabic-Indic digits read as ASCII.
fn ascii_digits(n: &str) -> String {
    n.trim().chars().map(|c| match c {
        '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
        '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
        c => c,
    }).collect()
}

/// CLDR plural category of a count ("one" / "other"; en: exactly "1", fa: i = 0 or n = 1). Locale digits are read too.
fn plural(locale: &str, n: &str) -> &'static str {
    let ascii = ascii_digits(n);
    match ascii.parse::<f64>() {
        _ if ascii == "1" => "one",
        Ok(v) if locale == "fa" && (v == 1.0 || (0.0..1.0).contains(&v)) => "one",
        _ => "other",
    }
}

/// Fluent select expressions `{ $n -> [one] … *[other] … }` resolved against `args` (exact `[1]` keys first,
/// then the plural category, then the `*` default).
/// Limitation: one variant per line, no nested selects, and `->` only in selects (the catalog test below checks
/// every `->` ends its line).
fn select(locale: &str, text: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("->").and_then(|a| rest[..a].rfind('{')) {
        out.push_str(&rest[..start]);
        let body = &rest[start + 1..];
        let (head, variants) = body.split_once("->").unwrap_or_default();
        let var = head.trim().trim_start_matches('$');
        // the variants end at the brace that closes the expression
        let (mut d, mut end) = (0, variants.len());
        for (i, c) in variants.char_indices() {
            match c {
                '{' => d += 1,
                '}' if d == 0 => {
                    end = i;
                    break;
                }
                '}' => d -= 1,
                _ => {}
            }
        }
        let value = args.iter().find(|(k, _)| *k == var).map_or("", |(_, v)| *v);
        let cat = plural(locale, value);
        let mut chosen = (None, None, None);
        for v in variants[..end].lines().map(str::trim).filter(|v| v.contains('[')) {
            let default = v.starts_with('*');
            let Some((key, text)) = v.trim_start_matches('*').strip_prefix('[').and_then(|v| v.split_once(']')) else { continue };
            let text = Some(text.trim());
            if key == ascii_digits(value) {
                chosen.0 = text;
            } else if key == cat {
                chosen.1 = chosen.1.or(text);
            }
            if default {
                chosen.2 = text;
            }
        }
        out.push_str(chosen.0.or(chosen.1).or(chosen.2).unwrap_or(""));
        rest = variants.get(end + 1..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

impl Strings {
    pub fn load(locale: &str) -> Self {
        let mut map: HashMap<String, String> = lines(Core::catalog("en").unwrap_or_default()).collect();
        let locale = if Core::catalog(locale).is_some() { locale } else { "en" };
        if locale != "en" {
            map.extend(lines(Core::catalog(locale).unwrap_or_default()));
        }
        Strings { locale: locale.to_string(), map }
    }

    /// The text of `id`; the id itself when unknown (visible, so it gets fixed).
    pub fn t(&self, id: &str) -> String {
        self.map.get(id).cloned().unwrap_or_else(|| id.to_string())
    }

    /// `t(id)` with its plural selects chosen and `{ $name }` placeables filled.
    pub fn t_with(&self, id: &str, args: &[(&str, &str)]) -> String {
        args.iter().fold(select(&self.locale, &self.t(id), args), |s, (k, v)| s.replace(&format!("{{ ${k} }}"), v))
    }

    /// A catalog date ("Dec 18", Jalali in Persian).
    pub fn date(&self, unix_secs: i64) -> String {
        i18n::short_date(&self.locale, unix_secs)
    }

    /// Numbers in the locale's digits.
    pub fn num(&self, text: &str) -> String {
        i18n::localize_digits(&self.locale, text)
    }

    pub fn rtl(&self) -> bool {
        i18n::is_rtl(&self.locale)
    }

    /// Localised country name for an ISO code (or `LAN`); the upper-case code when the catalog has none.
    pub fn country(&self, code: &str) -> String {
        let id = format!("ui-country-{}", code.to_lowercase());
        self.map.get(&id).cloned().unwrap_or_else(|| code.to_uppercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persian_overlays_english_and_fills_args() {
        let fa = Strings::load("fa");
        assert!(fa.rtl());
        assert_ne!(fa.t("ui-connect"), "Connect");
        // core ids fall back to English
        assert_eq!(fa.t("protocol-vless"), "VLESS");
        let en = Strings::load("xx");
        assert_eq!(en.locale, "en");
        assert_eq!(en.t_with("ui-share-server", &[("name", "Tokyo")]), "Share Tokyo");
        assert_eq!(en.country("de"), "Germany");
        assert_eq!(en.country("zz"), "ZZ");
    }

    #[test]
    fn plural_selects() {
        let en = Strings::load("en");
        assert_eq!(en.t_with("ui-set-matches", &[("count", "1")]), "1 match");
        assert_eq!(en.t_with("ui-set-matches", &[("count", "0")]), "0 matches");
        assert_eq!(en.t_with("ui-paste-links-found", &[("count", "1"), ("servers", "3")]), "1 share link · 3 servers");
        assert_eq!(en.t_with("ui-grp-updated-n", &[("ago", "now"), ("n", "1")]), "now · 1 server");
        let fa = Strings::load("fa");
        assert!(!fa.t_with("ui-sh-all", &[("n", "1")]).contains('{'));
        assert_ne!(fa.t_with("ui-sh-all", &[("n", "1")]), fa.t_with("ui-sh-all", &[("n", "2")]));
        assert_eq!(super::plural("fa", "۱"), "one");
        assert_eq!(super::plural("en", "2"), "other");
        assert_eq!(super::plural("en", "1.0"), "other");
        assert_eq!(super::plural("fa", "0"), "one");
        assert_eq!(fa.t_with("ui-sh-all", &[("n", "۱")]), fa.t_with("ui-sh-all", &[("n", "1")]));
        // USUB balancer rows
        assert_eq!(en.t_with("usub-members", &[("n", "1")]), "1 server");
        assert_eq!(en.t_with("usub-members", &[("n", "3")]), "3 servers");
        assert!(!fa.t_with("usub-members", &[("n", "3")]).contains(['{', '[']));

        for l in ["en", "fa"].iter().flat_map(|l| Core::catalog(l).unwrap_or_default().lines()) {
            assert!(!l.contains("->") || l.trim_end().ends_with("->"), "`->` outside a select head: {l}");
        }
    }
}

#[cfg(test)]
mod attr_tests {
    #[test]
    fn attributes_follow_their_message() {
        let got: Vec<_> = super::lines("# c\na = A { $n }\n    .x = AX\n  more text\nb = B\n").collect();
        let want = [("a", "A { $n }"), ("a.x", "AX"), ("b", "B")].map(|(k, v)| (k.to_string(), v.to_string()));
        assert_eq!(got, want);
    }
}
