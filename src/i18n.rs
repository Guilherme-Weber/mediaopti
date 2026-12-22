//! The window's language: English (the source texts) or Brazilian Portuguese.
//!
//! One catalog, `translations/pt_BR/LC_MESSAGES/mediaopti.po`, serves everything:
//! - texts in the `.slint` files, marked `@tr("...")`, which Slint bundles at build time;
//! - texts the Rust side puts in the window ([`tr`], [`trf`]: entries without a context);
//! - activity-log lines, translated for display only ([`log_line`]: entries with
//!   `msgctxt "log"`). The log files on disk stay in English: `scripts/log-summary.ps1`,
//!   `docs/known-failures.md` and the window's colouring read that wording.
//!
//! Placeholders: `{}` is copied as it is; in a log template, `{t}` is translated again as a
//! log fragment (a reason after "Failed on x:", a tag like `Images`). A translation keeps the
//! placeholders of its source in the same order. Anything without an entry stays English.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    PtBr,
}

impl Lang {
    /// All languages, in the order the Settings list shows them.
    pub const ALL: [Self; 2] = [Self::En, Self::PtBr];

    /// The code saved in the settings file.
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::PtBr => "pt-BR",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|l| l.code().eq_ignore_ascii_case(code))
    }

    /// The language's own name, as the Settings list shows it.
    pub fn name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::PtBr => "Português (Brasil)",
        }
    }

    /// The folder name under `translations/` that Slint selects (empty: the source texts).
    pub fn slint_locale(self) -> &'static str {
        match self {
            Self::En => "",
            Self::PtBr => "pt_BR",
        }
    }
}

thread_local! {
    // Everything that translates runs on the window's thread; per thread, tests running in
    // parallel can't change each other's language.
    static CURRENT: Cell<Lang> = const { Cell::new(Lang::En) };
}

pub fn current() -> Lang {
    CURRENT.with(Cell::get)
}

/// Sets the language of the Rust-side texts and, when a window exists, of the `.slint` ones.
/// Called on the window's thread.
pub fn set(lang: Lang) {
    CURRENT.with(|c| c.set(lang));
    let _ = slint::select_bundled_translation(lang.slint_locale());
}

/// The language a first start uses: Portuguese when Windows shows Portuguese, else English.
#[expect(unsafe_code, reason = "one Win32 call without arguments")]
pub fn system() -> Lang {
    // SAFETY: GetUserDefaultUILanguage takes no arguments and only reads the user's setting.
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    const LANG_PORTUGUESE: u16 = 0x16;
    if id & 0x3FF == LANG_PORTUGUESE {
        Lang::PtBr
    } else {
        Lang::En
    }
}

/// A fixed text of the window in the current language.
pub fn tr(en: &str) -> String {
    match current() {
        Lang::En => en.to_string(),
        Lang::PtBr => catalog()
            .ui
            .get(en)
            .cloned()
            .unwrap_or_else(|| en.to_string()),
    }
}

/// A text with `{}` placeholders, translated, then filled with `args` in order.
pub fn trf(en: &str, args: &[&dyn Display]) -> String {
    let template = tr(en);
    let mut out = String::with_capacity(template.len() + 16);
    let mut args = args.iter();
    let mut rest = template.as_str();
    while let Some(i) = rest.find("{}") {
        out.push_str(&rest[..i]);
        if let Some(a) = args.next() {
            out.push_str(&a.to_string());
        }
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

/// An activity-log line in the current language, for display. Unknown lines stay English.
pub fn log_line(en: &str) -> String {
    match current() {
        Lang::En => en.to_string(),
        Lang::PtBr => translate_log(en, 0),
    }
}

/// 337426 -> "337,426" ("337.426" in Portuguese)
pub fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let sep = if current() == Lang::PtBr { '.' } else { ',' };
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

/// "45.2 MB" -> "45,2 MB" in Portuguese (the decimal comma).
pub fn local_decimals(s: String) -> String {
    if current() == Lang::PtBr {
        s.replace('.', ",")
    } else {
        s
    }
}

/// 75 s -> "1:15", 3725 s -> "1:02:05"
pub fn format_duration(d: std::time::Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Rough time left from the share done so far: localized "about 3 h 20 min", or nothing
/// while too early to tell. (Files run largest first, so early estimates run high.)
pub fn format_eta(elapsed: std::time::Duration, fraction: f64) -> Option<String> {
    if fraction < 0.02 || fraction >= 1.0 || elapsed.as_secs() < 60 {
        return None;
    }
    let left = (elapsed.as_secs_f64() * (1.0 - fraction) / fraction) as u64;
    let m = left.div_ceil(60);
    Some(match m {
        0..=1 => tr("about a minute"),
        2..=59 => trf("about {} min", &[&m]),
        60..=1439 => trf("about {} h {} min", &[&(m / 60), &format!("{:02}", m % 60)]),
        _ => trf("about {} days {} h", &[&(m / 1440), &(m / 60 % 24)]),
    })
}

/// "1 video" / "3 videos"
pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        group_thousands(n),
        tr(if n == 1 { one } else { many })
    )
}

pub fn format_mb(value: f64) -> String {
    if value >= 10.0 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.1}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

/// Bytes as "38 B", "812 KB", "45.2 MB", "1.3 GB".
pub fn format_bytes(b: u64) -> String {
    local_decimals(bytes_en(b))
}

const KIB: f64 = 1024.0;
const MIB: f64 = KIB * KIB;

/// The unit is chosen after rounding: 1023.6 KB shows as "1.0 MB" and 1023.97 MB as "1.0 GB",
/// never as "1024 KB" or "1024.0 MB" (nor capped at "1023 KB", 1 KB short).
pub fn bytes_en(b: u64) -> String {
    let x = b as f64;
    if b < 1024 {
        format!("{b} B")
    } else if (x / KIB).round() < 1024.0 {
        format!("{:.0} KB", x / KIB)
    } else if (x / MIB * 10.0).round() < 10240.0 {
        format!("{:.1} MB", x / MIB)
    } else {
        format!("{:.1} GB", x / (MIB * KIB))
    }
}

/// Space saved: B below 1 KB, KB below 1 MB, MB below 1 GB, otherwise GB with one decimal
/// (each unit chosen after rounding, as in [`format_bytes`]).
pub fn format_saved(mb: f64) -> String {
    local_decimals(format_saved_en(mb))
}

fn format_saved_en(mb: f64) -> String {
    if mb <= 0.0 {
        return "0 MB".into();
    }
    let bytes = (mb * MIB).round() as u64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64 / KIB).round() < 1024.0 {
        format!("{:.0} KB", bytes as f64 / KIB)
    } else if mb.round() < 1024.0 {
        format!("{} MB", format_mb(mb))
    } else {
        format!("{:.1} GB", mb / 1024.0)
    }
}

fn translate_log(s: &str, depth: u8) -> String {
    if depth > 4 {
        return s.to_string();
    }
    for t in &catalog().log {
        if let Some(caps) = t.capture(s) {
            let mut out = String::with_capacity(s.len() + 16);
            for (i, lit) in t.to.literals.iter().enumerate() {
                out.push_str(lit);
                if let Some(slot) = t.to.slots.get(i) {
                    let (text, translate) = caps[i];
                    if *slot && translate {
                        out.push_str(&translate_log(text, depth + 1));
                    } else {
                        out.push_str(text);
                    }
                }
            }
            return out;
        }
    }
    s.to_string()
}

// ------------------------------------------------------------------------------ catalog

struct Catalog {
    ui: HashMap<String, String>,
    /// Log templates, the most specific (most literal text) first.
    log: Vec<Template>,
}

/// A text split around its placeholders: `literals.len() == slots.len() + 1`; a slot is
/// `true` when it is `{t}` (translated again).
#[derive(Debug)]
struct Pattern {
    literals: Vec<String>,
    slots: Vec<bool>,
}

impl Pattern {
    fn parse(s: &str) -> Self {
        let mut literals = vec![String::new()];
        let mut slots = Vec::new();
        let mut rest = s;
        loop {
            let next = [("{}", false), ("{t}", true)]
                .into_iter()
                .filter_map(|(p, t)| rest.find(p).map(|i| (i, p, t)))
                .min();
            let Some((i, p, t)) = next else {
                literals.last_mut().expect("starts with one").push_str(rest);
                return Self { literals, slots };
            };
            literals
                .last_mut()
                .expect("starts with one")
                .push_str(&rest[..i]);
            slots.push(t);
            literals.push(String::new());
            rest = &rest[i + p.len()..];
        }
    }

    fn literal_len(&self) -> usize {
        self.literals.iter().map(String::len).sum()
    }
}

#[derive(Debug)]
struct Template {
    from: Pattern,
    to: Pattern,
}

impl Template {
    /// The text of each slot when `s` matches the source pattern (leftmost literal after
    /// each slot; the last literal must end `s`).
    fn capture<'a>(&self, s: &'a str) -> Option<Vec<(&'a str, bool)>> {
        let lits = &self.from.literals;
        let mut rest = s.strip_prefix(lits[0].as_str())?;
        let mut caps = Vec::with_capacity(self.from.slots.len());
        for (i, &translate) in self.from.slots.iter().enumerate() {
            let lit = &lits[i + 1];
            let last = i + 1 == self.from.slots.len();
            let end = if last {
                rest.len()
                    .checked_sub(lit.len())
                    .filter(|&e| rest[e..] == **lit)?
            } else {
                rest.find(lit.as_str())?
            };
            let text = &rest[..end];
            if text.is_empty() {
                return None;
            }
            caps.push((text, translate));
            rest = &rest[end + lit.len()..];
        }
        if self.from.slots.is_empty() && !rest.is_empty() {
            return None;
        }
        Some(caps)
    }
}

const PT_BR_PO: &str = include_str!("../translations/pt_BR/LC_MESSAGES/mediaopti.po");

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut ui = HashMap::new();
        let mut log = Vec::new();
        for e in parse_po(PT_BR_PO) {
            if e.msgstr.is_empty() || e.msgid.is_empty() {
                continue;
            }
            match e.msgctxt.as_deref() {
                Some("log") => {
                    let from = Pattern::parse(&e.msgid);
                    let to = Pattern::parse(&e.msgstr);
                    // Two slots side by side can't be told apart; a translation must keep
                    // the slots of its source (checked by a test too).
                    let inner = from.literals.get(1..from.literals.len().saturating_sub(1));
                    let adjacent = inner.is_some_and(|l| l.iter().any(String::is_empty));
                    if from.slots == to.slots && !adjacent {
                        log.push(Template { from, to });
                    }
                }
                _ => {
                    ui.insert(e.msgid, e.msgstr);
                }
            }
        }
        log.sort_by_key(|t| std::cmp::Reverse(t.from.literal_len()));
        Catalog { ui, log }
    })
}

#[derive(Debug, Default)]
struct PoEntry {
    msgctxt: Option<String>,
    msgid: String,
    msgstr: String,
}

/// Reads the `msgctxt`/`msgid`/`msgstr` entries of a `.po` file (no plurals: none are used).
fn parse_po(po: &str) -> Vec<PoEntry> {
    #[derive(Clone, Copy)]
    enum Field {
        None,
        Ctxt,
        Id,
        Str,
    }
    let mut entries = Vec::new();
    let mut cur = PoEntry::default();
    let mut field = Field::None;
    let mut flush = |cur: &mut PoEntry| {
        if !cur.msgid.is_empty() || !cur.msgstr.is_empty() {
            entries.push(std::mem::take(cur));
        } else {
            *cur = PoEntry::default();
        }
    };
    for line in po.lines() {
        let line = line.trim();
        let (target, text) = if let Some(r) = line.strip_prefix("msgctxt ") {
            flush(&mut cur);
            (Field::Ctxt, r)
        } else if let Some(r) = line.strip_prefix("msgid ") {
            // A new entry, unless only its msgctxt has been read so far.
            if !cur.msgid.is_empty() || !cur.msgstr.is_empty() {
                flush(&mut cur);
            }
            (Field::Id, r)
        } else if let Some(r) = line.strip_prefix("msgstr ") {
            (Field::Str, r)
        } else if line.starts_with('"') {
            (field, line)
        } else {
            continue;
        };
        field = target;
        let s = unquote(text);
        match field {
            Field::Ctxt => cur.msgctxt.get_or_insert_with(String::new).push_str(&s),
            Field::Id => cur.msgid.push_str(&s),
            Field::Str => cur.msgstr.push_str(&s),
            Field::None => {}
        }
    }
    flush(&mut cur);
    entries
}

fn unquote(s: &str) -> String {
    // Exactly one quote each side: an escaped \" at the end belongs to the text.
    let s = s.trim();
    let inner = s.strip_prefix('"').unwrap_or(s);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_lang<T>(lang: Lang, f: impl FnOnce() -> T) -> T {
        let before = CURRENT.with(|c| c.replace(lang));
        let r = f();
        CURRENT.with(|c| c.set(before));
        r
    }

    #[test]
    fn po_parser_reads_contexts_and_continuations() {
        let po = "msgid \"\"\nmsgstr \"\"\n\"Language: pt_BR\\n\"\n\nmsgctxt \"log\"\nmsgid \"Saved {} from {}\"\nmsgstr \"Economizou {} \"\n\"de {}\"\n\nmsgid \"Quote \\\"x\\\"\"\nmsgstr \"Aspas \\\"x\\\"\"\n";
        let e = parse_po(po);
        assert_eq!(e.len(), 3);
        assert_eq!(e[1].msgctxt.as_deref(), Some("log"));
        assert_eq!(e[1].msgstr, "Economizou {} de {}");
        assert_eq!(e[2].msgid, "Quote \"x\"");
    }

    #[test]
    fn templates_capture_and_refill() {
        let t = Template {
            from: Pattern::parse("[{t}] Failed on {}: {t}"),
            to: Pattern::parse("[{t}] Falhou em {}: {t}"),
        };
        let caps = t.capture("[Images] Failed on a: b.png: why").unwrap();
        assert_eq!(
            caps.iter().map(|c| c.0).collect::<Vec<_>>(),
            ["Images", "a", "b.png: why"]
        );
        assert!(t.capture("[Images] Saved 1 MB from x").is_none());
    }

    /// Every slot of a source text is kept, in order, by its translation.
    #[test]
    fn translations_keep_their_placeholders() {
        for e in parse_po(PT_BR_PO) {
            if e.msgstr.is_empty() {
                continue;
            }
            let (a, b) = (Pattern::parse(&e.msgid), Pattern::parse(&e.msgstr));
            assert_eq!(
                a.slots, b.slots,
                "placeholders differ: {:?} -> {:?}",
                e.msgid, e.msgstr
            );
        }
    }

    /// The literal first argument of every call to one of `markers` in `code`, also when
    /// rustfmt put it on the line after the parenthesis.
    fn marked_texts(code: &str, markers: &[&str]) -> Vec<String> {
        let mut texts = Vec::new();
        for marker in markers {
            for (at, _) in code.match_indices(marker) {
                let part_of_a_name =
                    code[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
                let Some(body) = code[at + marker.len()..].trim_start().strip_prefix('"') else {
                    continue; // the function itself, or a text passed in a variable
                };
                if part_of_a_name {
                    continue;
                }
                let mut text = String::new();
                let mut chars = body.chars();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => match chars.next() {
                            // A string continued on the next line.
                            Some('\n') => chars = chars.as_str().trim_start().chars(),
                            Some(escaped) => text.push(escaped),
                            None => {}
                        },
                        '"' => break,
                        _ => text.push(c),
                    }
                }
                texts.push(text);
            }
        }
        texts
    }

    #[test]
    fn marked_texts_are_read_however_the_call_is_laid_out() {
        let code = "i18n::tr(\"one\"); trf(\n        \"two {}\",\n &[&1]); tr(\"a \\\n   b\"); \
                    str(\"not a call\"); tr(label)";
        assert_eq!(
            marked_texts(code, &["tr(", "trf("]),
            ["one", "a b", "two {}"]
        );
    }

    /// Every @tr text in the .slint files and every tr/trf text in the Rust code has a
    /// translation, so nothing is left in English by mistake.
    #[test]
    fn every_marked_text_is_translated() {
        let ids: std::collections::HashSet<String> = parse_po(PT_BR_PO)
            .into_iter()
            .filter(|e| !e.msgstr.is_empty() && e.msgctxt.is_none())
            .map(|e| e.msgid)
            .collect();
        let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
        let mut texts = Vec::new();
        for file in std::fs::read_dir(ui).unwrap() {
            let slint = std::fs::read_to_string(file.unwrap().path()).unwrap();
            let marked = slint.matches("@tr(").count();
            let found = marked_texts(&slint, &["@tr("]);
            assert_eq!(found.len(), marked, "an @tr( whose text was not read");
            texts.extend(found);
        }
        for (_, code) in crate::architecture::production_sources() {
            let code: String = code
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            texts.extend(marked_texts(&code, &["tr(", "trf("]));
        }
        assert!(texts.len() > 200, "only {} texts found", texts.len());
        let mut missing: Vec<String> = texts.into_iter().filter(|t| !ids.contains(t)).collect();
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "texts without a pt-BR translation: {missing:#?}"
        );
    }

    /// Translates the lines of a real log (`MEDIAOPTI_I18N_SAMPLE=<file>`, one English message
    /// per line, any "YYYY-MM-DD HH:MM:SS " start dropped) and lists those left in English.
    #[test]
    #[ignore = "reads a log file (MEDIAOPTI_I18N_SAMPLE)"]
    fn log_sample() {
        let path = std::env::var("MEDIAOPTI_I18N_SAMPLE").expect("set MEDIAOPTI_I18N_SAMPLE");
        let text = std::fs::read_to_string(path).unwrap();
        let (mut total, mut left) = (0, Vec::new());
        with_lang(Lang::PtBr, || {
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                let msg = line
                    .get(20..)
                    .filter(|_| line.as_bytes().get(4) == Some(&b'-'))
                    .unwrap_or(line);
                total += 1;
                let pt = log_line(msg);
                if pt == msg {
                    left.push(msg.to_string());
                } else {
                    println!("{pt}");
                }
            }
        });
        left.sort();
        left.dedup();
        println!(
            "--- {} of {total} lines translated; distinct lines left in English: {}",
            total - left.len(),
            left.len()
        );
        for l in &left {
            println!("EN {l}");
        }
    }

    #[test]
    fn log_lines_are_translated_for_display() {
        with_lang(Lang::PtBr, || {
            assert_eq!(
                log_line("[Images] Kept a.png (already optimal)"),
                "[Imagens] Mantido a.png (já está no ótimo)"
            );
            assert_eq!(
                log_line("[Images] Kept b.jpg: it has data after the end of the picture (a motion photo, second picture or gain map): kept as it is"),
                "[Imagens] Mantido b.jpg: tem dados depois do fim da imagem (foto com movimento, segunda imagem ou gain map): mantido como está"
            );
            assert_eq!(
                log_line("Something new nobody translated"),
                "Something new nobody translated"
            );
        });
        with_lang(Lang::En, || {
            assert_eq!(
                log_line("[Images] Kept a.png (already optimal)"),
                "[Images] Kept a.png (already optimal)"
            )
        });
    }

    #[test]
    fn formatting_helpers_respect_language() {
        use std::time::Duration;
        with_lang(Lang::En, || {
            assert_eq!(group_thousands(7), "7");
            assert_eq!(group_thousands(337_426), "337,426");
            assert_eq!(local_decimals("3.5 MB".into()), "3.5 MB");
            assert_eq!(format_mb(0.0), "0");
            assert_eq!(format_mb(3.04), "3");
            assert_eq!(format_mb(3.46), "3.5");
            assert_eq!(format_mb(192.4), "192");
            assert_eq!(format_saved(0.0), "0 MB");
            assert_eq!(format_saved(512.0 / (1024.0 * 1024.0)), "512 B");
            assert_eq!(format_saved(0.5), "512 KB");
            assert_eq!(format_saved(192.4), "192 MB");
            assert_eq!(format_saved(1611.1), "1.6 GB");
            assert_eq!(format_bytes(174), "174 B");
            assert_eq!(format_bytes(1023), "1023 B");
            assert_eq!(format_bytes(1024), "1 KB");
            assert_eq!(format_bytes(1024 * 1024), "1.0 MB");
            // The unit follows the rounded value (found by the property tests: "1023 KB" for
            // 1,048,065 bytes, "1024.0 MB" just below 1 GB).
            assert_eq!(format_bytes(1_048_065), "1.0 MB");
            assert_eq!(format_bytes((1 << 30) - 1), "1.0 GB");
            assert_eq!(format_saved(0.99994), "1 MB");
            assert_eq!(format_saved(1023.7), "1.0 GB");
            assert_eq!(format_duration(Duration::from_secs(75)), "1:15");
            assert_eq!(format_duration(Duration::from_secs(3725)), "1:02:05");
            assert_eq!(plural(1, "video", "videos"), "1 video");
            assert_eq!(plural(1200, "video", "videos"), "1,200 videos");
            assert_eq!(format_eta(Duration::from_secs(30), 0.5), None);
            assert_eq!(format_eta(Duration::from_secs(100), 0.01), None);
            assert_eq!(format_eta(Duration::from_secs(100), 1.0), None);
            assert_eq!(
                format_eta(Duration::from_secs(60), 0.5).as_deref(),
                Some("about a minute")
            );
            assert_eq!(
                format_eta(Duration::from_secs(120), 0.1).as_deref(),
                Some("about 18 min")
            );
            assert_eq!(
                format_eta(Duration::from_secs(600), 0.08).as_deref(),
                Some("about 1 h 55 min")
            );
            assert_eq!(
                format_eta(Duration::from_secs(3600), 0.02).as_deref(),
                Some("about 2 days 1 h")
            );
        });
        with_lang(Lang::PtBr, || {
            assert_eq!(group_thousands(337_426), "337.426");
            assert_eq!(local_decimals("3.5 MB".into()), "3,5 MB");
            assert_eq!(format_saved(1611.1), "1,6 GB");
            assert_eq!(format_bytes(1024 * 1024), "1,0 MB");
            assert_eq!(plural(1200, "video", "videos"), "1.200 videos");
            assert_eq!(
                format_eta(Duration::from_secs(60), 0.5).as_deref(),
                Some("cerca de 1 min")
            );
            assert_eq!(
                format_eta(Duration::from_secs(120), 0.1).as_deref(),
                Some("cerca de 18 min")
            );
            assert_eq!(
                format_eta(Duration::from_secs(600), 0.08).as_deref(),
                Some("cerca de 1 h 55 min")
            );
            assert_eq!(
                format_eta(Duration::from_secs(3600), 0.02).as_deref(),
                Some("cerca de 2 dias 1 h")
            );
        });
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::{bytes_en, format_duration, format_saved_en, group_thousands, set, Lang, KIB};

    /// "45.2 MB" -> (45.2, bytes in a MB).
    fn split_size(text: &str) -> (f64, f64) {
        let (number, unit) = text.split_once(' ').expect("a number and a unit");
        let unit = match unit {
            "B" => 1.0,
            "KB" => KIB,
            "MB" => KIB * KIB,
            "GB" => KIB * KIB * KIB,
            other => panic!("unit {other}"),
        };
        (number.parse().expect("a number"), unit)
    }

    /// Sizes anywhere, and many just below a unit's end, where rounding can reach 1024.
    fn byte_count() -> impl Strategy<Value = u64> {
        prop_oneof![
            any::<u64>(),
            0u64..1 << 32,
            (1u64 << 20) - 2048..1 << 20,
            (1u64 << 30) - (1 << 21)..1 << 30,
        ]
    }

    fn megabytes() -> impl Strategy<Value = f64> {
        prop_oneof![0.0f64..1e7, 0.0f64..2.0, 0.998f64..1.0, 1023.0f64..1024.0,]
    }

    proptest! {
        #[test]
        fn thousands_groups_hold_the_digits(n in any::<usize>(), portuguese in any::<bool>()) {
            set(if portuguese { Lang::PtBr } else { Lang::En });
            let sep = if portuguese { '.' } else { ',' };
            let text = group_thousands(n);
            let digits: String = text.chars().filter(|&c| c != sep).collect();
            prop_assert_eq!(digits, n.to_string());
            let groups: Vec<&str> = text.split(sep).collect();
            prop_assert!((1..=3).contains(&groups[0].len()), "{}", text);
            prop_assert!(groups[1..].iter().all(|g| g.len() == 3), "{}", text);
        }

        /// The number shown never reaches 1024 of its unit (that is the next unit) and is the
        /// size rounded to what the text shows.
        #[test]
        fn a_size_shows_its_rounded_value_below_the_next_unit(b in byte_count()) {
            let text = bytes_en(b);
            let (shown, unit) = split_size(&text);
            let exact = b as f64 / unit;
            if unit < KIB * KIB * KIB {
                prop_assert!(shown < 1024.0, "{} for {} bytes", text, b);
            }
            let step = if unit >= KIB * KIB { 0.05 } else { 0.5 };
            prop_assert!((shown - exact).abs() <= step + exact * 1e-12, "{} for {} bytes", text, b);
        }

        #[test]
        fn space_saved_shows_its_rounded_value_below_the_next_unit(mb in megabytes()) {
            let text = format_saved_en(mb);
            let (shown, unit) = split_size(&text);
            let exact = mb * KIB * KIB / unit;
            if unit < KIB * KIB * KIB {
                prop_assert!(shown < 1024.0, "{} for {} MB", text, mb);
            }
            // Whole bytes and KB, MB with one decimal below 10 and whole from there, GB with one.
            let step = if unit == KIB * KIB && exact < 10.0 || unit > KIB * KIB { 0.05 } else { 0.5 };
            // (Plus one byte: below 1 MB the size is rounded to bytes first.)
            prop_assert!((shown - exact).abs() <= step + 1.0 / unit + 1e-9, "{} for {} MB", text, mb);
        }

        #[test]
        fn a_duration_reads_back_as_its_seconds(secs in 0u64..10_000_000) {
            let text = format_duration(std::time::Duration::from_secs(secs));
            let fields: Vec<u64> = text.split(':').map(|f| f.parse().unwrap()).collect();
            let back = fields.iter().fold(0, |total, f| total * 60 + f);
            prop_assert_eq!(back, secs);
            prop_assert!(fields[1..].iter().all(|&f| f < 60), "{}", text);
            prop_assert!(text.split(':').skip(1).all(|f| f.len() == 2), "{}", text);
            prop_assert_eq!(fields.len() == 3, secs >= 3600);
        }
    }
}
