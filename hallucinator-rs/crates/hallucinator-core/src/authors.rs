use once_cell::sync::Lazy;
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

use crate::matching::fold_special_letters;

/// Common surname prefixes (case-insensitive).
static SURNAME_PREFIXES: Lazy<HashSet<&'static str>> = Lazy::new(|| {
    [
        "van", "von", "de", "del", "della", "di", "da", "al", "el", "la", "le", "ben", "ibn",
        "mac", "mc", "o",
    ]
    .into_iter()
    .collect()
});

/// Name suffixes to strip.
static NAME_SUFFIXES: Lazy<HashSet<&'static str>> =
    Lazy::new(|| ["jr", "sr", "ii", "iii", "iv", "v"].into_iter().collect());

/// Known organizational author names. When a ref_author matches one of these,
/// we check if the org name appears anywhere in the found_authors list instead
/// of doing normal name matching.
static ORG_AUTHOR_NAMES: Lazy<HashSet<&'static str>> = Lazy::new(|| {
    [
        "openai",
        "meta",
        "google",
        "deepmind",
        "anthropic",
        "microsoft",
        "deepseek",
        "deepseekai",
        "alibaba",
        "baidu",
        "tencent",
        "nvidia",
        "apple",
        "darpa",
        "ftc",
        "nasa",
        "nist",
        "ieee",
        "acm",
        "who",
        "oecd",
        "unesco",
        "european commission",
        "mistralai",
        "mistral",
        // Government departments/agencies (returned by GovInfo)
        "commerce department",
        "department of commerce",
        "department of defense",
        "department of energy",
        "department of homeland security",
        "department of justice",
        "congress",
        "senate",
        "gao",
        "cisa",
        "fda",
        "epa",
        "fcc",
        "sec",
    ]
    .into_iter()
    .collect()
});

/// Whether a source's author lists are complete enough that a citation author
/// absent from the record signals a genuine phantom (an added/fake author).
///
/// Two sources are excluded:
/// - **DBLP** truncates or omits authors (long rosters, handbook chapters,
///   organisational entries).
/// - **OpenAlex** aggregates metadata and frequently carries partial author
///   lists (e.g. tech reports credited to a single author) — the checker
///   already distrusts its authors by default (`check_openalex_authors`).
///
/// Every other backend (CrossRef, arXiv, Semantic Scholar, PubMed, Europe PMC,
/// …) carries a curated, full author list.
pub fn db_has_complete_authors(db_name: &str) -> bool {
    db_name != "DBLP" && db_name != "OpenAlex"
}

/// Whether `author` carries no real identifying information — either an
/// explicit "no named author" placeholder (`"Anonymous"`, `"N/A"`,
/// `"Unknown"`) or a bibliography-style "ditto" marker some citation
/// styles use for a repeated author instead of restating the name
/// (`"___"`, `"----"`, an em/en-dash run). A reference whose author list
/// is made up entirely of these carries nothing to compare against a
/// database's returned authors — see [`has_real_authors`].
fn is_placeholder_author(author: &str) -> bool {
    let trimmed = author.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_lowercase();
    if matches!(
        lower.as_str(),
        "anonymous" | "anon" | "anon." | "n/a" | "na" | "unknown"
    ) {
        return true;
    }
    // A run of underscores/hyphens/dashes standing in for "same as the
    // previous entry" (e.g. "___", "----", "—", "——").
    trimmed
        .chars()
        .all(|c| matches!(c, '_' | '-' | '\u{2014}' | '\u{2013}'))
}

/// Whether `authors` has at least one name that isn't a placeholder (see
/// [`is_placeholder_author`]) — i.e. whether there's anything real to
/// compare against a database's author list. Callers should treat "no
/// real authors" the same as an empty author list: skip the comparison
/// rather than flag a mismatch against a placeholder string that was
/// never meant to identify anyone.
pub fn has_real_authors(authors: &[String]) -> bool {
    authors.iter().any(|a| !is_placeholder_author(a))
}

/// Whether `db_name` is a source where an empty `found_authors` on an
/// otherwise-successful title match is normal, not a sign the match is
/// wrong — so it should be accepted rather than forced into
/// AuthorMismatch.
///
/// - **Web Search** (SearxNG) never returns author data at all.
/// - **DBLP** sometimes stores authorless records (handbook chapters,
///   anonymised/organisational entries like `journals/ccr/X12`).
/// - **Standards** (3GPP/IEEE/ISO/ITU-T/ETSI/W3C/NIST pattern matches)
///   has no per-author byline to return in the first place — the
///   "author" is the standards body itself, already captured in the
///   title, not a `found_authors` entry.
pub fn db_allows_empty_found_authors(db_name: &str) -> bool {
    matches!(db_name, "Web Search" | "DBLP" | "Standards")
}

/// Backwards-compatible entry point that assumes the source may omit authors
/// (DBLP-style leniency). Prefer [`validate_authors_with_source`] from the
/// checker so complete-author databases get the stricter phantom rule.
pub fn validate_authors(ref_authors: &[String], found_authors: &[String]) -> bool {
    validate_authors_with_source(ref_authors, found_authors, false)
}

/// Validate that at least one author in `ref_authors` matches one in `found_authors`.
///
/// Uses three modes:
/// - **Organization mode**: If ref_author is a known org name (e.g., "OpenAI"),
///   check if the org name appears in any found_author string.
/// - **Last-name-only mode**: If most PDF-extracted authors lack first names/initials,
///   compare only surnames (with partial suffix matching for multi-word surnames).
/// - **Full mode**: Normalize to "FirstInitial surname" and check for set intersection.
///
/// `complete_authors` = the matching database lists every author. When `true`,
/// a single citation author absent from the record is treated as a genuine
/// phantom (padded/fake author) and flagged as a mismatch; when `false` (DBLP
/// and other truncating indexes) the lenient "3+ phantoms and >25% of the
/// citation" floor is used to avoid false positives on incomplete records.
pub fn validate_authors_with_source(
    ref_authors: &[String],
    found_authors: &[String],
    complete_authors: bool,
) -> bool {
    if ref_authors.is_empty() || found_authors.is_empty() {
        return false;
    }

    // Check for organizational authors: when either the reference or the database
    // lists an org name (e.g., "OpenAI", "Qwen Team", "DeepSeek-AI") instead of
    // individual authors, skip author validation — we can't meaningfully compare
    // org names against individual contributor names.
    for author_list in [ref_authors, found_authors] {
        for author in author_list {
            let lower = author.trim().to_lowercase();
            // Strip hyphens for matching (e.g., "DeepSeek-AI" → "deepseekai")
            let dehyphen = lower.replace('-', "");

            // Direct match against known org names
            if ORG_AUTHOR_NAMES.contains(lower.as_str())
                || ORG_AUTHOR_NAMES.contains(dehyphen.as_str())
            {
                return true;
            }

            // "X Team" pattern: "Qwen Team", "DeepSeek-AI Team"
            let words: Vec<&str> = lower.split_whitespace().collect();
            if words.last() == Some(&"team") && words.len() <= 3 {
                return true;
            }
        }
    }

    let ref_clean: Vec<&str> = ref_authors
        .iter()
        .map(|a| a.trim())
        .filter(|a| !a.is_empty())
        .collect();

    // Determine if ref authors are last-name-only
    let last_name_only_count = ref_clean
        .iter()
        .filter(|a| !has_first_name_or_initial(a))
        .count();
    let ref_are_last_name_only = last_name_only_count > ref_clean.len() / 2;

    if ref_are_last_name_only {
        let ref_surnames: Vec<String> = ref_authors
            .iter()
            .filter_map(|a| {
                let s = get_last_name(a);
                if s.is_empty() { None } else { Some(s) }
            })
            .collect();

        let found_surnames: Vec<String> = found_authors
            .iter()
            .filter_map(|a| {
                let s = get_last_name(a);
                if s.is_empty() { None } else { Some(s) }
            })
            .collect();

        for rn in &ref_surnames {
            for fn_ in &found_surnames {
                if rn == fn_ {
                    return true;
                }
                // Check if one surname ends with the other
                if fn_.ends_with(rn.as_str()) || rn.ends_with(fn_.as_str()) {
                    return true;
                }
            }
        }
        false
    } else {
        // Phantom-author guard — when the citation lists noticeably
        // more authors than the DB record, count the surnames in the
        // citation that don't appear in the DB record. A few unmatched
        // names are tolerable (typos, unusual transliterations), but a
        // citation that pads several unrelated names onto a real
        // paper's author list — common for AI-hallucinated
        // bibliographies that splice famous co-authors onto an existing
        // title — should be flagged as a mismatch even though the
        // genuine authors still overlap. Skipped when ref ≤ found (the
        // et-al-truncation case is handled below).
        //
        // We don't gate on `found.len() >= 3` like a more conservative
        // guard would: some DB records are themselves incomplete
        // (DBLP's StackGuard entry has just 1 author of the real 10,
        // and citations with 9 phantoms vs that single hit are common
        // padded-citation patterns). Trusting DB completeness here
        // would hand a "verified" stamp to citations whose author list
        // bears no resemblance to the indexed paper. Better to flag
        // and let the user mark safe than to silently approve.
        if ref_authors.len() > found_authors.len() {
            // Use the same `<initial>:<surname>` fingerprint as the
            // mark-safe identity key (`compute_fp_identity` in cache.rs)
            // — it's strictly stronger than `get_last_name` for the
            // phantom check. Two cases this fixes vs. the surname-only
            // form:
            //
            //  * Particle-prefixed surnames where one side carries the
            //    particle and the other doesn't ("Emiliano De Cristofaro"
            //    vs DBLP's "Cristofaro, E."). `get_last_name` produced
            //    "de cristofaro" vs "cristofaro" → phantom inflated.
            //  * Initial collisions where two authors share a surname
            //    but have different initials ("J. Smith" vs "A. Smith");
            //    surname-only would have called these the same person.
            //
            // The `et al.` token is stripped by author_fingerprint
            // returning None on an unparseable string, so we don't need
            // the explicit `last != "al"` guard the surname-only form
            // had.
            let found_fps: HashSet<String> = found_authors
                .iter()
                .filter_map(|a| crate::cache::author_fingerprint(a))
                .collect();
            let phantom_count = ref_authors
                .iter()
                .filter(|a| {
                    let Some(fp) = crate::cache::author_fingerprint(a) else {
                        return false;
                    };
                    if found_fps.contains(&fp) {
                        return false;
                    }
                    // Last-name-first citation style ("Ekparinya Parinya"):
                    // an ambiguous two-token name also matches in swapped
                    // order, so it isn't a phantom.
                    if is_ambiguous_two_token(a) {
                        let swapped: Vec<&str> = a.split_whitespace().rev().collect();
                        if crate::cache::author_fingerprint(&swapped.join(" "))
                            .is_some_and(|sfp| found_fps.contains(&sfp))
                        {
                            return false;
                        }
                    }
                    true
                })
                .count();
            // Complete-author databases (CrossRef, arXiv, OpenAlex, …) list
            // every author, so any citation author absent from the record is a
            // genuine phantom — flag even a single added name. DBLP and other
            // truncating indexes may legitimately omit authors, so there we keep
            // the conservative floor: 3+ phantoms that also make up >25% of the
            // citation (the absolute floor ignores one or two unmatched names
            // from typos/transliterations; the percentage floor keeps it from
            // firing on long-but-mostly-correct rosters).
            let phantom_flagged = if complete_authors {
                phantom_count >= 1
            } else {
                phantom_count >= 3 && phantom_count * 4 > ref_authors.len()
            };
            if phantom_flagged {
                return false;
            }
        }

        // "Wrong co-authors" guard, for every list-length relation: a citation
        // that keeps a real author but swaps or invents others (real title,
        // real first author, fabricated co-authors) must not verify just
        // because a single name overlaps.
        //
        // A cited author is a phantom only if it is a judgeable person name
        // (see `judged_tokens`) and NONE of its name tokens occurs in any
        // record name (tolerating one typo/transposition). This is blind to
        // name order, initials and punctuation ("Tsai J" vs "J Tsai"), so it
        // only fires on names with no counterpart at all. Legitimate "et al."
        // truncation (all cited names on the record) has no phantoms.
        //
        //  * Complete sources: any single phantom is flagged.
        //  * Incomplete sources (DBLP, OpenAlex): only when the record is at
        //    least as long as the citation (a shorter one may simply omit
        //    authors), and only with 2+ phantoms making up a majority.
        //
        // Skipped when the record itself looks unreliable: it lists
        // organisations/venues (e.g. "National Institute of Standards and
        // Technology (NIST)"), repeats an author, or has a garbled name
        // ("... andNoach"). Comparing against such a record proves nothing.
        if (complete_authors || found_authors.len() >= ref_authors.len())
            && !found_authors.iter().any(|a| is_non_person(a))
            && !record_looks_corrupt(found_authors)
        {
            let token_phantoms = token_phantoms(ref_authors, found_authors).len();
            let flagged = if complete_authors {
                token_phantoms >= 1
            } else {
                token_phantoms >= 2 && token_phantoms * 2 > ref_authors.len()
            };
            if flagged {
                return false;
            }
        }

        let ref_set: HashSet<String> = ref_authors.iter().map(|a| normalize_author(a)).collect();
        let found_set: HashSet<String> =
            found_authors.iter().map(|a| normalize_author(a)).collect();

        if !ref_set.is_disjoint(&found_set) {
            return true;
        }

        // Surname-based fallback: compare just last names when initial-based
        // comparison fails. This handles format mismatches like:
        // - "C. Gregory" (Initial + Surname) vs "Gregory Cohen" (FirstName + Surname)
        //   where the surname "Gregory" appears as a first name in the other format
        // - Accent differences already handled by strip_diacritics in get_last_name
        let ref_surnames: HashSet<String> = ref_authors
            .iter()
            .filter_map(|a| {
                let s = get_last_name(a);
                if s.is_empty() { None } else { Some(s) }
            })
            .collect();
        let found_surnames: HashSet<String> = found_authors
            .iter()
            .filter_map(|a| {
                let s = get_last_name(a);
                if s.is_empty() { None } else { Some(s) }
            })
            .collect();

        if !ref_surnames.is_disjoint(&found_surnames) {
            return true;
        }

        // Handle truncated author lists ("et al."):
        // If the reference has significantly fewer authors than the DB result,
        // check if ALL extracted authors appear in the found authors (subset match).
        // This handles cases where the PDF says "Gentry et al." (1 author) but
        // the DB returns all 5 authors including Gentry.
        // Threshold is 5 because ACM format typically shows up to 5 authors
        // before "et al.", and USENIX/IEEE show up to 3.
        if ref_authors.len() < found_authors.len()
            && ref_authors.len() <= 5
            && !ref_surnames.is_empty()
            && ref_surnames.is_subset(&found_surnames)
        {
            return true;
        }

        // Last-name-first (LNF) citation style: some papers cite as
        // "Surname Given, Surname Given, …" (no commas inside a name, no
        // initials). get_last_name picks the *last* token, which is actually
        // the given name in this order — so surname matching fails even
        // though the authors are correct (e.g. "Ekparinya Parinya" vs DBLP's
        // "Parinya Ekparinya").
        //
        // When both lists look like two-token proper-noun names without
        // initials (the common ambiguous shape), also consider the *first*
        // token as a candidate surname. We only take this branch as a
        // fallback after direct surname comparison has failed, so it can't
        // create false positives — any overlap surfaced here was invisible
        // to the stricter checks above.
        if ref_authors.iter().all(|a| is_ambiguous_two_token(a))
            && found_authors.iter().any(|a| is_ambiguous_two_token(a))
        {
            let ref_first_tokens: HashSet<String> = ref_authors
                .iter()
                .filter_map(|a| first_token_lower(a))
                .collect();
            if !ref_first_tokens.is_disjoint(&found_surnames) {
                return true;
            }
        }

        false
    }
}

/// Lowercased, diacritic-folded alphabetic tokens (length ≥ 2) of a name.
/// Single-letter initials are too weak to be evidence either way; 2-letter
/// tokens are kept because many surnames (Wu, Lu, Li) are that short.
fn name_tokens(name: &str) -> Vec<String> {
    // Drop apostrophes so "Andr’as" and "O'Brien" stay single tokens.
    strip_diacritics(&name.replace(['\u{2019}', '\''], ""))
        .to_lowercase()
        .split(|c: char| !c.is_alphabetic())
        .filter(|t| t.chars().count() >= 2)
        // Fold German-style transliterations so "Tuexen"/"Tüxen" (→ "tuxen")
        // and "Guerses"/"Gürses" agree.
        .map(|t| t.replace("ue", "u").replace("oe", "o").replace("ae", "a"))
        .collect()
}

/// Words that mark a string as an organisation, venue or title fragment
/// rather than a person ("Pattern Recognition", "Qwen Team", "Computer
/// Applications"), usually extraction artefacts in the cited author list.
const NON_PERSON_WORDS: &[&str] = &[
    "security",
    "privacy",
    "symposium",
    "conference",
    "proceedings",
    "journal",
    "transactions",
    "workshop",
    "ieee",
    "acm",
    "usenix",
    "arxiv",
    "preprint",
    "recognition",
    "pattern",
    "cloud",
    "computing",
    "computer",
    "vision",
    "networks",
    "systems",
    "science",
    "letters",
    "review",
    "magazine",
    "press",
    "university",
    "institute",
    "department",
    "laboratory",
    "corporation",
    "inc",
    "team",
    "group",
    "consortium",
    "lab",
    "labs",
    "committee",
    "foundation",
    "association",
    "organization",
    "agency",
    "ministry",
    "report",
    "technical",
    "applications",
    "application",
    "process",
    "lett",
    "inf",
    "cognition",
    "national",
    "commission",
    "council",
    "graphics",
    "engineering",
    "intelligence",
    "dec",
    "jan",
    "feb",
    "mar",
    "apr",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "oct",
    "nov",
    "cvpr",
    "iccv",
    "eccv",
    "neurips",
    "nips",
    "icml",
    "iclr",
    "ndss",
    "ccs",
    "sp",
    "al",
    "et",
    // Conference-location fragments parsed as authors ("San Diego, CA, USA",
    // "Los Alamitos") and stray title words ("Active Learning"). Treating a
    // real "Francisco"/"Diego" as unjudgeable only makes the guards more
    // conservative.
    "san",
    "los",
    "las",
    "new",
    "york",
    "francisco",
    "diego",
    "jose",
    "angeles",
    "alamitos",
    "california",
    "usa",
    "virtual",
    "france",
    "learning",
    "active",
];

/// True if the string looks like an organisation, venue or title fragment.
fn is_non_person(name: &str) -> bool {
    name.contains(['(', ')', '@'])
        || name_tokens(name)
            .iter()
            .any(|t| NON_PERSON_WORDS.contains(&t.as_str()))
}

/// Cited authors with no counterpart in `found_authors`: judgeable person
/// names (see [`judged_tokens`]) none of whose name tokens occurs in any
/// `found_authors` name (one typo/transposition tolerated; name order,
/// initials, punctuation, transliteration and glued/hyphenated variants
/// ignored).
pub(crate) fn token_phantoms<'a>(
    ref_authors: &'a [String],
    found_authors: &[String],
) -> Vec<&'a String> {
    let found_tokens: HashSet<String> = found_authors.iter().flat_map(|a| name_tokens(a)).collect();
    ref_authors
        .iter()
        .filter(|a| {
            let Some(toks) = judged_tokens(a) else {
                return false;
            };
            let hit = |t: &String| {
                found_tokens.contains(t)
                    || (t.chars().count() >= 5
                        && found_tokens
                            .iter()
                            .any(|f| f.chars().count() >= 5 && within_one_edit(t, f)))
            };
            // Also accept the name's tokens glued together ("Das-Sarma" vs
            // "DasSarma").
            !toks.iter().any(hit) && !found_tokens.contains(&toks.concat())
        })
        .collect()
}

/// Whether a complete-author database's roster (which already failed author
/// validation) is authoritative evidence that the citation *adds* authors to
/// that same paper, so that it should override a lenient verification from a
/// truncating index (DBLP/OpenAlex) or from another source.
///
/// All of the following must hold:
///  * the record is reliable (no organisations, duplicates or garbled names);
///  * the citation covers the record: every judgeable record author has a name
///    token in the citation. This is the "same paper" evidence, and it
///    tolerates changed first names/initials, unlike a strict-subset test. A
///    same-title *different* paper has disjoint authors and fails it;
///  * the citation has at least one phantom against the record; and
///  * every such phantom is also absent from every roster in `all_rosters`:
///    a name any other database lists is a real co-author this record merely
///    omitted (e.g. an arXiv version predating a co-author), not a fabrication.
pub fn complete_roster_contradicts_citation(
    ref_authors: &[String],
    complete_roster: &[String],
    all_rosters: &[&[String]],
) -> bool {
    if complete_roster.is_empty()
        || complete_roster.iter().any(|a| is_non_person(a))
        || record_looks_corrupt(complete_roster)
    {
        return false;
    }
    // The record must contain at least one judgeable person name to compare.
    if !complete_roster.iter().any(|a| judged_tokens(a).is_some()) {
        return false;
    }
    if !token_phantoms(complete_roster, ref_authors).is_empty() {
        return false;
    }
    let phantoms = token_phantoms(ref_authors, complete_roster);
    if phantoms.is_empty() {
        return false;
    }
    let everyone: Vec<String> = all_rosters.iter().flat_map(|r| r.iter().cloned()).collect();
    phantoms
        .iter()
        .all(|p| token_phantoms(std::slice::from_ref(*p), &everyone).len() == 1)
}

/// A record whose author list is visibly corrupt: the same author twice, or a
/// word glued onto a name by a failed extraction ("Hsu andNoach").
fn record_looks_corrupt(found_authors: &[String]) -> bool {
    let mut seen = HashSet::new();
    for a in found_authors {
        let key = name_tokens(a).join(" ");
        if !key.is_empty() && !seen.insert(key) {
            return true;
        }
        let b = a.as_bytes();
        if (0..b.len().saturating_sub(4)).any(|i| {
            (i == 0 || !b[i - 1].is_ascii_alphanumeric())
                && &b[i..i + 3] == b"and"
                && b[i + 3].is_ascii_uppercase()
        }) {
            return true;
        }
    }
    false
}

/// Name tokens of a cited author we can fairly judge against a record, or
/// `None` for strings we cannot (single tokens such as "Security" or glued
/// "JacobDevlin", digits, abbreviated title fragments like "Inf. Process.
/// Lett.", organisations/venues). Such entries never count as phantoms.
fn judged_tokens(name: &str) -> Option<Vec<String>> {
    if name.chars().any(|c| c.is_ascii_digit()) || is_non_person(name) {
        return None;
    }
    // Spacing accent marks left by broken LaTeX/PDF extraction ("P˘as˘areanu").
    if name.contains([
        '\u{2d8}', '\u{b4}', '`', '^', '\u{a8}', '\u{2d9}', '\u{2c7}', '\u{b8}', '\u{af}',
    ]) {
        return None;
    }
    // "Inf.", "revisited." — an abbreviated word is not a person's name;
    // only initials ("J.") and "Jr."/"Sr." end in a period.
    if name.split_whitespace().any(|w| {
        w.chars().count() > 3
            && w.ends_with('.')
            && !w.eq_ignore_ascii_case("jr.")
            && !w.eq_ignore_ascii_case("sr.")
    }) {
        return None;
    }
    let toks = name_tokens(name);
    (toks.len() >= 2).then_some(toks)
}

/// Edit distance ≤ 1 (substitution, insertion, deletion, or adjacent swap).
fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a == b {
        return true;
    }
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    if a.len() == b.len() {
        let d: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
        return d.len() == 1
            || (d.len() == 2 && d[1] == d[0] + 1 && a[d[0]] == b[d[1]] && a[d[1]] == b[d[0]]);
    }
    let (short, long) = if a.len() < b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let i = (0..short.len())
        .find(|&i| short[i] != long[i])
        .unwrap_or(short.len());
    short[i..] == long[i + 1..]
}

/// A name is "ambiguous two-token" if it's exactly two whitespace-separated
/// tokens, both begin with an uppercase letter, and neither is an initial or
/// carries a period (i.e. we cannot tell Given-Family from Family-Given).
fn is_ambiguous_two_token(name: &str) -> bool {
    // split_whitespace already handles leading/trailing whitespace.
    let parts: Vec<&str> = name.split_whitespace().collect();
    if parts.len() != 2 {
        return false;
    }
    for p in &parts {
        if p.contains('.') || p.len() < 2 {
            return false;
        }
        let first = p.chars().next().unwrap();
        if !first.is_uppercase() {
            return false;
        }
    }
    true
}

/// Lowercase first whitespace-separated token (with trailing punctuation
/// trimmed). Used only by the LNF fallback above.
fn first_token_lower(name: &str) -> Option<String> {
    let first = name.split_whitespace().next()?;
    let first = first.trim_end_matches(|c: char| !c.is_alphanumeric());
    if first.is_empty() {
        None
    } else {
        Some(strip_diacritics(first).to_lowercase())
    }
}

/// Drop a trailing DBLP-style 4-digit disambiguation suffix
/// (`"Wenbo Guo 0001"` → `["Wenbo", "Guo"]`). Without this, downstream
/// surname extraction would treat `0001` as the surname.
fn strip_dblp_suffix<'a>(parts: &[&'a str]) -> Vec<&'a str> {
    if parts.len() >= 2 {
        let last = *parts.last().unwrap();
        if last.len() == 4 && last.bytes().all(|b| b.is_ascii_digit()) {
            return parts[..parts.len() - 1].to_vec();
        }
    }
    parts.to_vec()
}

/// Extract surname from name parts, handling multi-word surnames and suffixes.
fn get_surname_from_parts(parts: &[&str]) -> String {
    if parts.is_empty() {
        return String::new();
    }

    // Strip DBLP disambiguation suffix and name suffixes
    let mut parts = strip_dblp_suffix(parts);
    while parts.len() >= 2
        && NAME_SUFFIXES.contains(parts.last().unwrap().to_lowercase().trim_end_matches('.'))
    {
        parts.pop();
    }

    if parts.is_empty() {
        return String::new();
    }

    // Check for three-part surnames like "De La Cruz"
    if parts.len() >= 3
        && SURNAME_PREFIXES.contains(parts[parts.len() - 3].to_lowercase().trim_end_matches('.'))
    {
        return parts[parts.len() - 3..].join(" ");
    }

    // Check for two-part surnames like "Van Bavel"
    if parts.len() >= 2
        && SURNAME_PREFIXES.contains(parts[parts.len() - 2].to_lowercase().trim_end_matches('.'))
    {
        return parts[parts.len() - 2..].join(" ");
    }

    parts.last().unwrap().to_string()
}

/// Strip diacritics and normalize typographic characters for comparison.
/// "Müller" → "Muller", "Crépeau" → "Crepeau", "Müßig" → "Mussig",
/// "Adıgüzel" → "Adiguzel", "O'Brien" → "O'Brien"
fn strip_diacritics(s: &str) -> String {
    // Normalize curly quotes/apostrophes to ASCII before NFKD
    // (NFKD doesn't decompose U+2019 RIGHT SINGLE QUOTATION MARK)
    let s = s
        .replace(['\u{2019}', '\u{2018}'], "'") // curly single quotes → apostrophe
        .replace(['\u{201C}', '\u{201D}'], "\""); // curly double quotes → straight
    // Fold ß/ı/ø/… to their DBLP/arXiv-style ASCII transliteration; NFKD alone
    // would leave these untouched and the ASCII filter would then drop them.
    let s = fold_special_letters(&s);
    s.nfkd().filter(|c| c.is_ascii()).collect()
}

/// Normalize an author name to "FirstInitial surname" format for comparison.
fn normalize_author(name: &str) -> String {
    // Strip diacritics first so comparisons are accent-insensitive
    let name = strip_diacritics(name.trim());
    let name = name.trim();

    // AAAI "Surname, Initials" format
    if name.contains(',') {
        let parts: Vec<&str> = name.splitn(2, ',').collect();
        let surname = parts[0].trim();
        let initials = if parts.len() > 1 { parts[1].trim() } else { "" };
        let first_initial = initials.chars().next().unwrap_or(' ');
        return format!("{} {}", first_initial, surname.to_lowercase());
    }

    let raw_parts: Vec<&str> = name.split_whitespace().collect();
    if raw_parts.is_empty() {
        return String::new();
    }
    let parts = strip_dblp_suffix(&raw_parts);
    if parts.is_empty() {
        return String::new();
    }

    // Springer "Surname Initial" format: last part is 1-2 uppercase letters
    if parts.len() >= 2 {
        let last = *parts.last().unwrap();
        if last.len() <= 2 && last.chars().all(|c| c.is_uppercase()) {
            let surname = parts[..parts.len() - 1].join(" ");
            let initial = last.chars().next().unwrap();
            return format!("{} {}", initial, surname.to_lowercase());
        }
    }

    // Standard: "FirstName LastName"
    let surname = get_surname_from_parts(&parts);
    let first_initial = parts[0].chars().next().unwrap_or(' ');
    format!("{} {}", first_initial, surname.to_lowercase())
}

/// Get the last name from an author name string (public API for orchestrator).
pub fn get_last_name_public(name: &str) -> String {
    get_last_name(name)
}

/// Get the last name from an author name string.
fn get_last_name(name: &str) -> String {
    // Strip diacritics for accent-insensitive comparison
    let name = strip_diacritics(name.trim());
    let name = name.trim();

    // AAAI "Surname, Initials" format
    if name.contains(',') {
        return name.split(',').next().unwrap().trim().to_lowercase();
    }

    let parts: Vec<&str> = name.split_whitespace().collect();
    if parts.is_empty() {
        return String::new();
    }

    get_surname_from_parts(&parts).to_lowercase()
}

/// Check if a name contains a first name or initial (not just a surname).
fn has_first_name_or_initial(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }

    // "Surname, Initial" format
    if name.contains(',') {
        let parts: Vec<&str> = name.splitn(2, ',').collect();
        return parts.len() > 1 && !parts[1].trim().is_empty();
    }

    let parts: Vec<&str> = name.split_whitespace().collect();
    // Strip name suffixes
    let core_parts: Vec<&str> = parts
        .iter()
        .filter(|p| !NAME_SUFFIXES.contains(p.to_lowercase().trim_end_matches('.')))
        .copied()
        .collect();

    if core_parts.len() <= 1 {
        return false;
    }

    // Check for initials in non-last positions
    for part in &core_parts[..core_parts.len() - 1] {
        if part.trim_end_matches('.').len() == 1 {
            return true;
        }
    }

    // Check Springer "Surname Initial" format (last part is 1-2 uppercase)
    let last = *core_parts.last().unwrap();
    if last.len() <= 2 && last.chars().all(|c| c.is_uppercase()) {
        return true;
    }

    // Check if first part is a first name
    let first = core_parts[0].trim_end_matches('.');
    if first.len() >= 2
        && first.chars().next().is_some_and(|c| c.is_uppercase())
        && !SURNAME_PREFIXES.contains(first.to_lowercase().as_str())
        && core_parts.len() >= 2
    {
        let second = core_parts[1].trim_end_matches('.');
        if second.len() >= 2 && second.chars().next().is_some_and(|c| c.is_uppercase()) {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_has_real_authors_anonymous_is_placeholder() {
        assert!(!has_real_authors(&s(&["Anonymous"])));
        assert!(!has_real_authors(&s(&["anonymous"])));
        assert!(!has_real_authors(&s(&["Anon."])));
    }

    #[test]
    fn test_has_real_authors_ditto_marker_is_placeholder() {
        assert!(!has_real_authors(&s(&["___"])));
        assert!(!has_real_authors(&s(&["----"])));
        assert!(!has_real_authors(&s(&["\u{2014}"]))); // em-dash
    }

    #[test]
    fn test_has_real_authors_mixed_list_counts_as_real() {
        // One placeholder alongside a real name still carries real
        // information to compare.
        assert!(has_real_authors(&s(&["Anonymous", "Jane Doe"])));
    }

    #[test]
    fn test_has_real_authors_empty_list_is_not_real() {
        assert!(!has_real_authors(&s(&[])));
    }

    #[test]
    fn test_has_real_authors_normal_name_is_real() {
        assert!(has_real_authors(&s(&["John Smith"])));
    }

    #[test]
    fn test_db_allows_empty_found_authors() {
        assert!(db_allows_empty_found_authors("Web Search"));
        assert!(db_allows_empty_found_authors("DBLP"));
        assert!(db_allows_empty_found_authors("Standards"));
        assert!(!db_allows_empty_found_authors("CrossRef"));
        assert!(!db_allows_empty_found_authors("OpenAlex"));
    }

    #[test]
    fn test_validate_authors_basic() {
        assert!(validate_authors(
            &s(&["John Smith", "Alice Jones"]),
            &s(&["John Smith", "Bob Brown"]),
        ));
    }

    #[test]
    fn added_author_flagged_for_complete_source_only() {
        // Citation = real authors + one fabricated co-author.
        let cited = s(&[
            "Weihao Ye",
            "Qiong Wu",
            "Zhiyuan Chen",
            "Wenhao Lin",
            "Yiyi Zhou",
        ]);
        let real = s(&["Weihao Ye", "Qiong Wu", "Wenhao Lin", "Yiyi Zhou"]);

        // Complete source (arXiv/CrossRef/…): a single phantom is a real
        // added author → mismatch.
        assert!(!validate_authors_with_source(&cited, &real, true));
        // DBLP-style incomplete source: tolerate it (may just be a truncated
        // record) → still a match.
        assert!(validate_authors_with_source(&cited, &real, false));
        // Backwards-compatible entry point stays lenient.
        assert!(validate_authors(&cited, &real));
    }

    #[test]
    fn swapped_coauthors_flagged_regardless_of_length() {
        let real = s(&[
            "Ann Xavier",
            "Ilia Shum",
            "Tia Fan",
            "Jay Hay",
            "Nic Carl",
            "Dan Fab",
        ]);
        let same_len = s(&[
            "Ann Xavier",
            "Jo Zhan",
            "Mo Bal",
            "Lu Berg",
            "Max Fisch",
            "Eve Kord",
        ]);
        let shorter = s(&["Ann Xavier", "Jo Zhan", "Mo Bal"]);
        assert!(!validate_authors_with_source(&same_len, &real, true));
        assert!(!validate_authors_with_source(&shorter, &real, true));
        // DBLP-style truncated record (shorter than the citation): lenient.
        let short_record = s(&["Ann Xavier"]);
        assert!(validate_authors_with_source(&shorter, &short_record, false));
        // DBLP-style: record not much shorter than the citation → flagged too.
        assert!(!validate_authors_with_source(&same_len, &real, false));
        // et-al truncation (all cited authors on the record) still verifies.
        let et_al = s(&["Ann Xavier", "Ilia Shum"]);
        assert!(validate_authors_with_source(&et_al, &real, true));
        assert!(validate_authors_with_source(&et_al, &real, false));
    }

    #[test]
    fn single_invented_coauthor_flagged_for_complete_source() {
        let real = s(&["Ann Xavier", "Ilia Shum", "Tia Fan", "Jay Hay"]);
        let swapped = s(&["Ann Xavier", "Ilia Shum", "Tia Fan", "Gus Fabrikant"]);
        assert!(!validate_authors_with_source(&swapped, &real, true));
        // DBLP-style: a single unmatched name is tolerated.
        assert!(validate_authors_with_source(&swapped, &real, false));
        // One-typo and transposition tolerance.
        let typo = s(&["Ann Xavier", "Ilia Shum", "Tia Fan", "Jay Hya"]);
        assert!(validate_authors_with_source(&typo, &real, true));
    }

    #[test]
    fn extraction_noise_is_not_a_phantom() {
        let real = s(&["Ann Xavier", "Ilia Shum", "Tia Fan"]);
        for junk in [
            "Privacy (SP)",
            "Security",
            "Computer Applications",
            "JacobDevlin",
            "revisited. Inf. Process. Lett.",
            "Llama Team",
            "AI @ Meta",
            "Dec",
        ] {
            let cited = vec![
                "Ann Xavier".to_string(),
                "Ilia Shum".to_string(),
                junk.to_string(),
            ];
            assert!(
                validate_authors_with_source(&cited, &real, true),
                "{junk} must not count as a phantom"
            );
        }
        // Glued / apostrophe / hyphen variants of real names.
        assert!(validate_authors_with_source(
            &s(&["Ann Xavier", "N. Das-Sarma"]),
            &s(&["Ann Xavier", "Nova DasSarma"]),
            true
        ));
        assert!(validate_authors_with_source(
            &s(&["Ann Xavier", "Andr’as Luk’acs"]),
            &s(&["Ann Xavier", "András Lukács"]),
            true
        ));
        // Organisation records disable the guard.
        assert!(validate_authors_with_source(
            &s(&["Peter Mell", "Timothy Grance"]),
            &s(&[
                "Commerce Department",
                "National Institute of Standards (NIST)"
            ]),
            true
        ));
    }

    #[test]
    fn corrupt_records_and_garbled_cited_names_skip_the_guard() {
        let cited = s(&["Ann Xavier", "Ilia Shum", "Gus Fabrikant"]);
        // Duplicate author in the record.
        let dup = s(&["Ann Xavier", "Ilia Shum", "Ilia Shum"]);
        assert!(validate_authors_with_source(&cited, &dup, true));
        // Word glued onto a record name.
        let glued = s(&["Ann Xavier", "Ilia Shum andNoach", "Tia Fan"]);
        assert!(validate_authors_with_source(&cited, &glued, true));
        // Legit camel-case surnames are NOT treated as corruption.
        let mc = s(&["Ann Xavier", "Ilia Shum", "Pat McCorry"]);
        assert!(!validate_authors_with_source(&cited, &mc, true));
        // LaTeX accent garble in the cited name.
        assert!(validate_authors_with_source(
            &s(&["Ann Xavier", "C. P\u{2d8}as\u{2d8}areanu"]),
            &s(&["Ann Xavier", "Corina Pasareanu"]),
            true
        ));
    }

    #[test]
    fn transliterated_names_are_not_phantoms() {
        assert!(validate_authors_with_source(
            &s(&["G. Fairhurst", "M. Tuexen", "I. Ruengeler", "T. Voelker"]),
            &s(&["G. Fairhurst", "M. Tüxen", "I. Rüngeler", "T. Völker"]),
            true
        ));
    }

    #[test]
    fn name_format_variants_are_not_phantoms() {
        // Surname-first / initials-after formats must not look like swapped authors.
        assert!(validate_authors_with_source(
            &s(&["Wang Lei", "Long Yunhui"]),
            &s(&["Lei Wang", "Yunhui Long", "Kai Chen"]),
            true
        ));
        assert!(validate_authors_with_source(
            &s(&["J Tsai", "AL Chien", "S Leung"]),
            &s(&["Tsai J", "Chien AL", "Leung S"]),
            true
        ));
    }

    #[test]
    fn matching_authors_pass_on_complete_source() {
        // No phantom: identical roster (order-independent) must still verify
        // under the strict complete-source rule.
        let a = s(&["Jane Roe", "John Doe"]);
        let b = s(&["John Doe", "Jane Roe"]);
        assert!(validate_authors_with_source(&a, &b, true));
    }

    #[test]
    fn db_completeness_excludes_dblp_and_openalex() {
        assert!(!db_has_complete_authors("DBLP"));
        assert!(!db_has_complete_authors("OpenAlex"));
        for db in [
            "arXiv",
            "CrossRef",
            "Semantic Scholar",
            "PubMed",
            "Europe PMC",
        ] {
            assert!(db_has_complete_authors(db), "{db} should be complete");
        }
    }

    #[test]
    fn test_validate_authors_no_overlap() {
        assert!(!validate_authors(&s(&["John Smith"]), &s(&["Bob Brown"]),));
    }

    #[test]
    fn test_validate_authors_last_name_only() {
        // Last-name-only mode
        assert!(validate_authors(
            &s(&["Smith", "Jones"]),
            &s(&["John Smith", "Alice Jones"]),
        ));
    }

    #[test]
    fn test_validate_authors_multi_word_surname() {
        assert!(validate_authors(
            &s(&["Jay Van Bavel"]),
            &s(&["J. J. Van Bavel"]),
        ));
    }

    #[test]
    fn test_validate_authors_aaai_format() {
        assert!(validate_authors(
            &s(&["Bail, C. A.", "Jones, M."]),
            &s(&["Christopher Bail", "Michael Jones"]),
        ));
    }

    #[test]
    fn test_normalize_author_springer() {
        assert_eq!(normalize_author("Abrahao S"), "S abrahao");
    }

    #[test]
    fn test_normalize_author_standard() {
        assert_eq!(normalize_author("John Smith"), "J smith");
    }

    #[test]
    fn test_normalize_author_aaai() {
        assert_eq!(normalize_author("Bail, C. A."), "C bail");
    }

    #[test]
    fn test_get_last_name_multi_word() {
        assert_eq!(get_last_name("Jay Van Bavel"), "van bavel");
    }

    #[test]
    fn test_dblp_homonym_suffix_stripped() {
        // DBLP appends 4-digit homonym suffixes ("Wenbo Guo 0001") to
        // disambiguate same-named authors. The suffix must not leak
        // into surname extraction or normalization.
        assert_eq!(get_last_name("Wenbo Guo 0001"), "guo");
        assert_eq!(normalize_author("Wenbo Guo 0001"), "W guo");
        assert!(validate_authors(
            &s(&["Wenbo Guo"]),
            &s(&["Wenbo Guo 0001", "Alice Jones"]),
        ));
    }

    #[test]
    fn test_empty() {
        assert!(!validate_authors(&[], &s(&["Smith"])));
        assert!(!validate_authors(&s(&["Smith"]), &[]));
    }

    #[test]
    fn test_org_author_openai() {
        // "OpenAI" as ref author should match found authors from the OpenAI org
        assert!(validate_authors(
            &s(&["OpenAI"]),
            &s(&["Josh Achiam", "Steven Adler"]),
        ));
    }

    #[test]
    fn test_org_author_team() {
        // "Qwen Team" as org author — skip validation, accept any found authors
        assert!(validate_authors(
            &s(&["Qwen Team"]),
            &s(&["An Yang", "Baosong Yang"]),
        ));
    }

    #[test]
    fn test_org_author_meta() {
        // "Meta" is a known org — skip validation
        assert!(validate_authors(
            &s(&["Meta"]),
            &s(&["Hugo Touvron", "Thibaut Lavril"]),
        ));
    }

    #[test]
    fn test_org_author_deepseek() {
        // "DeepSeek-AI" with hyphen should also match
        assert!(validate_authors(&s(&["DeepSeek-AI"]), &s(&["Some Author"]),));
    }

    #[test]
    fn test_org_author_found_side() {
        // DBLP returns "DeepSeek-AI" as org, but PDF has individual authors
        assert!(validate_authors(
            &s(&["Daya Guo", "Dejian Yang", "Haowei Zhang"]),
            &s(&["DeepSeek-AI"]),
        ));
    }

    #[test]
    fn test_accent_insensitive_muller() {
        // "Müller" from PDF should match "Muller" from DB
        assert!(validate_authors(
            &s(&["Nicolas M. Müller"]),
            &s(&["Nicolas M. Muller"]),
        ));
    }

    #[test]
    fn test_accent_insensitive_crepeau() {
        // "Crépeau" should match "Crepeau"
        assert!(validate_authors(
            &s(&["C. Crépeau", "D. Gottesman"]),
            &s(&["Claude Crepeau", "Daniel Gottesman"]),
        ));
    }

    #[test]
    fn test_accent_insensitive_doupe() {
        // "Doupé" should match "Doupe"
        assert!(validate_authors(
            &s(&["Huahong Tu", "Adam Doupé"]),
            &s(&["Huahong Tu", "Adam Doupe"]),
        ));
    }

    #[test]
    fn test_accent_insensitive_tramer() {
        // "Tramèr" should match "Tramer"
        assert!(validate_authors(
            &s(&["Florian Tramèr"]),
            &s(&["Florian Tramer"]),
        ));
    }

    #[test]
    fn test_sharp_s_folds_to_ss() {
        // PDF: "Müßig", DBLP/arXiv: "Mussig" (ß → ss).
        // NFKD alone would drop ß and produce "Mig", which never matched.
        assert!(validate_authors(&s(&["Hans Müßig"]), &s(&["Hans Mussig"]),));
    }

    #[test]
    fn test_dotless_i_folds_to_i() {
        // PDF: "Adıgüzel" (Turkish dotless i), DBLP: "Adiguzel".
        // NFKD alone would drop ı and produce "Adgzel", which never matched.
        assert!(validate_authors(
            &s(&["Cemal Adıgüzel"]),
            &s(&["Cemal Adiguzel"]),
        ));
    }

    #[test]
    fn test_slashed_o_folds_to_o() {
        // PDF: "Bjørn Østergaard", DBLP: "Bjorn Ostergaard".
        assert!(validate_authors(
            &s(&["Bjørn Østergaard"]),
            &s(&["Bjorn Ostergaard"]),
        ));
    }

    #[test]
    fn test_l_with_stroke_folds_to_l() {
        // PDF: "Wojciech Łukasz", DBLP: "Wojciech Lukasz".
        assert!(validate_authors(
            &s(&["Wojciech Łukasz"]),
            &s(&["Wojciech Lukasz"]),
        ));
    }

    #[test]
    fn test_accent_insensitive_last_name_only() {
        // Last-name-only mode with accents
        assert!(validate_authors(
            &s(&["Müller", "Köbis"]),
            &s(&["Nicolas Muller", "Nils Kobis"]),
        ));
    }

    #[test]
    fn test_curly_quote_obrien() {
        // PDF uses curly quote U+2019, DB uses straight apostrophe
        assert!(validate_authors(
            &s(&["Sean O\u{2019}Brien"]),
            &s(&["Sean O'Brien"]),
        ));
    }

    #[test]
    fn test_et_al_subset_single_author() {
        // PDF says "Gentry" (et al. truncated), DB has "Boneh, Gentry"
        assert!(validate_authors(
            &s(&["Craig Gentry"]),
            &s(&["Dan Boneh", "Craig Gentry"]),
        ));
    }

    #[test]
    fn test_phantom_authors_padded_citation_rejected() {
        // Real USENIX 2022 paper "Are Your Sensitive Attributes Private?"
        // has 5 authors. A hallucinated citation pads in 5 famous security
        // researchers as fake co-authors — the genuine 5 still overlap, so
        // the standard intersection would pass. The phantom-author guard
        // must catch this and flag it as a mismatch.
        assert!(!validate_authors(
            &s(&[
                "Shagufta Mehnaz",
                "Sayanton V Dibbo",
                "Roberta De Viti",
                "Ehsanul Kabir",
                "Björn B Brandenburg",
                "Stefan Mangard",
                "Ninghui Li",
                "Elisa Bertino",
                "Michael Backes",
                "Emiliano De Cristofaro",
            ]),
            &s(&[
                "Shagufta Mehnaz",
                "Sayanton V. Dibbo",
                "Ehsanul Kabir",
                "Ninghui Li",
                "Elisa Bertino",
            ]),
        ));
    }

    #[test]
    fn test_phantom_authors_one_extra_still_passes() {
        // A single unmatched name (e.g., a typo'd or unusual
        // transliteration) shouldn't trip the guard — only sustained
        // padding should.
        assert!(validate_authors(
            &s(&[
                "Alice Author",
                "Bob Author",
                "Carol Author",
                "Dave Author",
                "Eve Author",
                "Frank Typo",
            ]),
            &s(&[
                "Alice Author",
                "Bob Author",
                "Carol Author",
                "Dave Author",
                "Eve Author",
            ]),
        ));
    }

    #[test]
    fn test_phantom_authors_fires_even_with_small_found() {
        // Real failure: DBLP's StackGuard (USENIX 1998) entry has only
        // one author indexed (Crispan Cowan) although the actual paper
        // has 10. A padded citation (10 ref authors, 1 DBLP author, 9
        // surnames not matching the lone DB author) used to pass the
        // standard intersection because the phantom guard was gated on
        // `found.len() >= 3` — DB-completeness is too generous a
        // benefit-of-the-doubt when the citation/DB skew is this
        // extreme. The guard now fires regardless of DB size, so
        // citations that don't match the indexed author list (whatever
        // its size) are flagged as mismatches.
        assert!(!validate_authors(
            &s(&[
                "Crispan Cowan",
                "Calton Pu",
                "Dave Maier",
                "Heather Hintony",
                "Jonathan Walpole",
                "Peat Bakke",
                "Steve Beattie",
                "Aaron Grier",
                "Perry Wagle",
                "Qian Zhang",
            ]),
            &s(&["Crispan Cowan"]),
        ));
    }

    #[test]
    fn test_phantom_authors_use_fingerprint_normalization() {
        // The phantom guard now keys on `<initial>:<surname>`
        // fingerprints (the same form `compute_fp_identity` uses) so
        // particle-prefixed surnames don't inflate the phantom count
        // when one side carries the particle and the other doesn't:
        //   ref:  "Emiliano De Cristofaro"  →  e:cristofaro
        //   db:   "Cristofaro, E."          →  e:cristofaro
        // Surname-only would have produced "de cristofaro" vs
        // "cristofaro" — different — and counted the matched author
        // as a phantom. With fingerprints they collide, so a citation
        // whose authors all match the DB record (even via different
        // surname formats) doesn't trip the guard.
        assert!(validate_authors(
            &s(&[
                "Alice Author",
                "Bob Author",
                "Carol Author",
                "Emiliano De Cristofaro",
            ]),
            &s(&[
                "Alice Author",
                "Bob Author",
                "Carol Author",
                "Cristofaro, E.",
            ]),
        ));
    }

    #[test]
    fn test_et_al_subset_two_authors() {
        // PDF says "Dwork, Roth" (et al. truncated), DB has "Dwork, Roth, Others"
        assert!(validate_authors(
            &s(&["Cynthia Dwork", "Aaron Roth"]),
            &s(&["Cynthia Dwork", "Aaron Roth", "Guy Rothblum"]),
        ));
    }

    #[test]
    fn test_et_al_no_false_positive() {
        // Subset match should NOT match when ref authors are NOT in found authors
        assert!(!validate_authors(
            &s(&["John Smith"]),
            &s(&["Alice Jones", "Bob Brown"]),
        ));
    }

    #[test]
    fn test_et_al_many_ref_authors_no_subset() {
        // When ref has many authors (>3), subset match is disabled,
        // so completely different authors should NOT match
        assert!(!validate_authors(
            &s(&["X. Alpha", "Y. Beta", "Z. Gamma", "W. Delta"]),
            &s(&[
                "A. One", "B. Two", "C. Three", "D. Four", "E. Five", "F. Six"
            ]),
        ));
    }

    // ─── Fix D: last-name-first citation style ───

    #[test]
    fn test_lnf_style_matches_dblp_given_family() {
        // USENIX 2025 case: "The attack of the clones against proof-of-authority"
        // cited as "Ekparinya Parinya, Gramoli Vincent, and Jourjon Guillaume"
        // — family-first — while DBLP has standard "Parinya Ekparinya",
        // "Vincent Gramoli", "Guillaume Jourjon".
        assert!(validate_authors(
            &s(&["Ekparinya Parinya", "Gramoli Vincent", "Jourjon Guillaume"]),
            &s(&["Parinya Ekparinya", "Vincent Gramoli", "Guillaume Jourjon"]),
        ));
    }

    #[test]
    fn test_lnf_style_still_rejects_wrong_paper() {
        // LNF fallback must not turn unrelated authors into a match.
        // "Alice Bob, Charlie Dave" (two-token, ambiguous) against unrelated
        // surnames — no first-token or last-token overlap either way.
        assert!(!validate_authors(
            &s(&["Alice Bob", "Charlie Dave"]),
            &s(&["Eve Foster", "Frank Greene"]),
        ));
    }

    #[test]
    fn test_lnf_fallback_skipped_when_names_have_initials() {
        // When names carry initials, the ordering is unambiguous — the
        // LNF fallback should not fire. This guards against enabling the
        // fallback for normal IEEE-style refs and accidentally matching
        // "J. Smith" to DBLP's "Smith John" just because both contain "smith".
        assert!(!validate_authors(
            &s(&["J. Smith"]),
            &s(&["Alice Kumar", "Robert Chen"]),
        ));
    }

    #[test]
    fn test_is_ambiguous_two_token() {
        assert!(is_ambiguous_two_token("Ekparinya Parinya"));
        assert!(is_ambiguous_two_token("Gramoli Vincent"));
        // Three tokens — not ambiguous two-token
        assert!(!is_ambiguous_two_token("John M. Smith"));
        // Initial — not ambiguous
        assert!(!is_ambiguous_two_token("J. Smith"));
        assert!(!is_ambiguous_two_token("Smith J."));
        // One token
        assert!(!is_ambiguous_two_token("Madonna"));
        // Lowercase — not a proper noun
        assert!(!is_ambiguous_two_token("john smith"));
    }
}
