use once_cell::sync::Lazy;
use regex::Regex;

use crate::config::ParsingConfig;

/// Segmentation strategy identifier for scoring and debugging
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SegmentationStrategy {
    Ieee,
    Numbered,
    Aaai,
    Neurips,
    MlFullName,
    SpringerNature,
    Fallback,
}

impl SegmentationStrategy {
    /// Specificity score: explicit structural markers score higher
    pub fn specificity_score(&self) -> f64 {
        match self {
            Self::Ieee => 1.0,
            Self::Numbered => 0.95,
            Self::Aaai => 0.8,
            Self::Neurips => 0.8,
            Self::MlFullName => 0.8,
            Self::SpringerNature => 0.75,
            Self::Fallback => 0.3,
        }
    }
}

/// A single segmented reference.
///
/// `number` carries the explicit list number the segmenter parsed from the
/// text — the `N` in `[N]` for IEEE, or the `N` in `N.` for the numbered
/// style. Strategies with no explicit marker (author-year, fallback) leave
/// it `None`, and the caller falls back to a positional number.
///
/// Keeping the explicit number is what keeps the reported reference number
/// aligned with the paper: if a later step drops or merges a segment, every
/// surviving reference still reports its true `[N]` instead of drifting by
/// one (the position-based off-by-one bug).
#[derive(Debug, Clone)]
pub struct Segment {
    pub text: String,
    pub number: Option<usize>,
}

impl Segment {
    /// Segment whose list number is known from an explicit marker.
    fn numbered(text: String, number: usize) -> Self {
        Segment {
            text,
            number: Some(number),
        }
    }

    /// Segment from a strategy with no explicit list marker.
    fn unnumbered(text: String) -> Self {
        Segment { text, number: None }
    }
}

/// Result of a single segmentation strategy attempt
#[derive(Debug, Clone)]
pub struct SegmentationResult {
    pub strategy: SegmentationStrategy,
    pub references: Vec<Segment>,
}

/// Locate the references section in the document text.
///
/// Searches for common reference section headers (References, Bibliography, Works Cited)
/// and returns the text between the header and any end markers (Appendix, Acknowledgments, etc.).
/// Falls back to the last 30% of the document if no header is found.
pub fn find_references_section(text: &str) -> Option<String> {
    find_references_section_with_config(text, &ParsingConfig::default())
}

/// Config-aware version of [`find_references_section`].
pub(crate) fn find_references_section_with_config(
    text: &str,
    config: &ParsingConfig,
) -> Option<String> {
    static HEADER_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?i)\n\s*(?:References|Bibliography|Works\s+Cited)\s*\n").unwrap()
    });

    let header_re = config.section_header_re.as_ref().unwrap_or(&HEADER_RE);

    // When multiple header matches exist (e.g. "Bibliography" appears as both
    // a section heading AND as running headers on subsequent pages), pick the
    // match whose subsequent text contains the most bracketed reference markers
    // like [1], [2], etc. This prefers the real section heading (which captures
    // all references) over running headers (which only capture a tail).
    //
    // If no match has bracketed markers, fall back to the last match (handles
    // the case where "References" appears in table headers before the real list).
    static BRACKET_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\n\s*\[\d+\]").unwrap());

    let matches: Vec<_> = header_re.find_iter(text).collect();
    let best = if matches.len() > 1 {
        matches.iter().max_by_key(|m| {
            let rest = &text[m.end()..];
            BRACKET_RE.find_iter(rest).count()
        })
    } else {
        matches.last()
    };
    if let Some(m) = best {
        let ref_start = m.end();
        let rest = &text[ref_start..];

        static END_RE: Lazy<Regex> = Lazy::new(|| {
            // Match common end-of-references markers:
            // - Explicit section headers: Appendix, Acknowledgments, etc.
            // - Single-letter appendix sections: "A\nAppendix", "A\nTechnical Lemmas" (common in NeurIPS)
            // - Conference checklists: "NeurIPS Paper Checklist", "ICML Checklist", etc.
            // - Mathematical proof sections with equation numbers
            //
            // IMPORTANT: "Appendix" must be followed by whitespace, letter/number, or end-of-line.
            // NOT followed by a colon (e.g., "Artifact Appendix: Title" in a reference).
            Regex::new(concat!(
                r"(?i)\n\s*(?:",
                // Explicit "Appendix" header (not followed by colon to avoid matching reference titles)
                r"Appendix(?:\s+[A-Z0-9]|\s*\n|\s*$)|",
                // Common post-bibliography section headers
                r"Acknowledgments|Acknowledgements|Supplementary|",
                r"Ethics\s+Statement|Ethical\s+Considerations|Broader\s+Impact|",
                // Conference checklists
                r"(?:\w+\s+)?(?:Paper\s+)?Checklist|",
                // Single-letter appendix sections: "A\nTechnical Lemmas" (NeurIPS style)
                r"[A-Z]\n\s*(?:Appendix|Technical|Proofs?|Additional|Extended|Experimental|",
                r"Derivations?|Algorithms?|Detailed?|Implementation|Analysis|Benchmark|",
                r"Datasets?|Ablation|Hyperparameters?|Prompt|Annotation|Evaluation|",
                r"Training|Baseline|Reproducibility|Limitations?|Discussion|",
                r"Examples?|Supplementary|Survey|Questionnaire|Full|Further|",
                r"Post-Processing|Human|Category|Scoring|Results)|",
                // Single-letter appendix sections, general form:
                // "A\nTitle Case Heading" or "A\nALL CAPS HEADING" —
                // whatever the appendix's actual topic is. The curated
                // keyword list above is always one paper behind whatever
                // topic word it hasn't seen yet: confirmed missing a
                // qualitative-research paper's appendix title, which let
                // 250+ appendix bullet points and paragraphs leak into
                // the references section and get chopped into fake
                // reference entries by the segmenter. A letter genuinely
                // isolated on its own line, followed by a short,
                // digit-free, capitalized heading line, is essentially
                // never legitimate reference content — citations are
                // dense with years, page numbers, and punctuation, never
                // structured this way.
                r"[A-Z]\n\s*[A-Z][\p{L} ,:'\u{2019}-]{1,79}\n|",
                // "A.\n\nTitle" pattern (ACM/LREC appendix with period after letter)
                r"[A-Z]\.\s*\n\s*(?:Prompt|Annotation|Evaluation|Training|Baseline|",
                r"Full|Further|Additional|Detailed?|Post-Processing|Human|Category|",
                r"Scoring|Results|Supplementary|Survey|Questionnaire|Examples?|",
                r"Reproducibility|Implementation|Limitations?|Discussion|",
                r"Proof|Derivation|Algorithm|Benchmark|Dataset|Ablation|",
                r"Hyperparameter|Extended|Experimental|Analysis|Error)|",
                // "A.1", "B.2" numbered appendix sub-sections on their own line
                r"[A-Z]\.\d+\s*\n",
                r")",
            ))
            .unwrap()
        });

        let end_re = config.section_end_re.as_ref().unwrap_or(&END_RE);

        let ref_end = if let Some(end_m) = end_re.find(rest) {
            end_m.start()
        } else {
            rest.len()
        };

        let section = &rest[..ref_end];
        if !section.trim().is_empty() {
            return Some(section.to_string());
        }
    }

    // Fallback: last N% of document (default 30%, i.e. fraction = 0.7)
    let cutoff = (text.len() as f64 * config.fallback_fraction) as usize;
    // Don't split in the middle of a UTF-8 codepoint
    let cutoff = text
        .char_indices()
        .map(|(i, _)| i)
        .find(|&i| i >= cutoff)
        .unwrap_or(cutoff);
    Some(text[cutoff..].to_string())
}

/// Strip conference page headers/footers that get embedded in PDF text extraction.
///
/// These headers appear when PDF pages are concatenated and break pattern matching.
/// Examples:
/// - "USENIX Association\n34th USENIX Security Symposium    2477" (split across lines)
/// - "USENIX Association 34th USENIX Security Symposium 2477" (single line)
/// - "216 34th USENIX Security Symposium USENIX Association"
fn strip_page_headers(text: &str) -> String {
    // USENIX headers can span multiple lines in PDF extraction:
    // "USENIX Association\n34th USENIX Security Symposium    2477"
    // Match both single-line and multi-line variants
    static USENIX_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?m)(?:USENIX\s+Association\s*\n?\s*)?(?:\d+\s+)?\d+(?:st|nd|rd|th)\s+USENIX\s+(?:Security\s+Symposium|OSDI|ATC|NSDI|HotCloud|WOOT|FAST|LISA|SREcon)(?:\s+USENIX\s+Association)?(?:\s+\d+)?"
        ).unwrap()
    });

    // "USENIX Association" on its own line (often appears before the symposium line)
    static USENIX_ASSOC_ONLY: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?m)^\s*USENIX\s+Association\s*$").unwrap());

    // IEEE S&P, EuroS&P, etc.
    static IEEE_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?m)^\s*(?:\d+\s+)?(?:IEEE\s+)?(?:Symposium\s+on\s+Security\s+and\s+Privacy|S&P|EuroS&P)(?:\s+\d{4})?(?:\s+\d+)?\s*$"
        ).unwrap()
    });

    // NDSS
    static NDSS_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?m)^\s*(?:\d+\s+)?(?:Network\s+and\s+Distributed\s+System\s+Security\s+Symposium|NDSS)(?:\s+\d{4})?(?:\s+\d+)?\s*$"
        ).unwrap()
    });

    // CCS
    static CCS_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?m)^\s*(?:\d+\s+)?(?:ACM\s+)?(?:Conference\s+on\s+Computer\s+and\s+Communications\s+Security|CCS)(?:\s+['\u{2018}\u{2019}]?\d{2,4})?(?:\s+\d+)?\s*$"
        ).unwrap()
    });

    // ACM conference headers: "CONF 'YY, Month DD–DD, YYYY, City, Country"
    // Examples: "ASIA CCS '26, June 01–05, 2026, Bangalore, India"
    //           "CHI '24, May 11-16, 2024, Honolulu, HI, USA"
    static ACM_CONF_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?m)(?:ASIA\s+CCS|CHI|UIST|CSCW|MobiSys|MobiCom|SenSys|UbiComp|IMC|SIGCOMM|SOSP|OSDI|PLDI|POPL|ICSE|FSE|ASE|ISSTA|WWW|KDD|SIGIR|SIGMOD|VLDB|ICML|NeurIPS|ICLR|CVPR|ICCV|ECCV|ACL|EMNLP|NAACL)\s*['\u{2018}\u{2019}]?\d{2}(?:,\s*(?:January|February|March|April|May|June|July|August|September|October|November|December)\s+\d{1,2}[–-]\d{1,2},\s*\d{4})?,\s*[A-Za-z \t,.]+"
        ).unwrap()
    });

    // ACM author/affiliation header that sometimes appears: "Author Name, Affiliation"
    // Pattern: "O.A Akanji, M. Egele, and G. StringhiniASIA CCS"
    // This handles concatenated author names with conference names
    static ACM_AUTHOR_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?m)[A-Z]\.\s*[A-Za-z]+(?:,\s*[A-Z]\.\s*[A-Za-z]+)*(?:,\s*and\s+[A-Z]\.\s*[A-Za-z]+)?(?:ASIA\s+CCS|CHI|WWW|CCS)"
        ).unwrap()
    });

    // Anonymized acmart submissions (`\\documentclass[...,anonymous]{acmart}`)
    // print "Anon." as the short author list in the even-page running header.
    // Only a line consisting of nothing but "Anon." (optionally with a page
    // number) is removed, so an inline "Anon. 2020. Title..." citation is safe.
    static ANON_HEADER: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?m)^[ \t]*Anon\.[ \t]*(?:\d{1,4}[ \t]*)?$").unwrap());

    // Thesis/book running headers: "Bibliography" or "References" repeated at the
    // top of each page, adjacent to a page number. Two orderings:
    //   "84\nBIBLIOGRAPHY\n"  (page number before header)
    //   "BIBLIOGRAPHY\n85\n"  (header before page number)
    static THESIS_RUNNING_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?im)(?:\n\s*\d{1,4}\s*\n\s*(?:bibliography|references)\s*\n|\n\s*(?:bibliography|references)\s*\n\s*\d{1,4}\s*\n)"
        ).unwrap()
    });

    // ACM acmart template placeholder running header. When authors don't fill in
    // \acmConference, the default placeholder appears at the top of every page:
    //   "[Paper short title]
    //    Conference'17, July 2017, Washington, DC, USA"
    // Both lines must be stripped (the line above "Conference'YY" is the paper
    // title running header, paired with the conference info in acmart format).
    // Also handles real conference info with day ranges (e.g., "July 14-18, 2017").
    static ACM_PLACEHOLDER_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?m)\n[^\n]+\n\s*Conference\s*['\u{2018}\u{2019}]?\d{2,4},\s*\w+\s+(?:\d{1,2}(?:[-–]\d{1,2})?,\s*)?\d{4},\s*[^\n]+"
        ).unwrap()
    });

    // PoPETs (Proceedings on Privacy Enhancing Technologies) running headers.
    //
    // PoPETs uses two running-header formats, one per page side:
    //
    //   Even page (left):  "Proceedings on Privacy Enhancing Technologies 2026(1)"
    //                      (journal name + year/issue, no title, no page number)
    //
    //   Odd page (right):  "QUICstep: Evaluating … circumvention
    //                       Proceedings on Privacy Enhancing Technologies 2026(1)"
    //                      (paper title preceding the journal name + year/issue)
    //
    // The KEY distinguishing marker is that the year/issue follows the journal
    // name with NO comma — i.e.:
    //   Header:   "Proceedings on Privacy Enhancing Technologies 2026(1)"
    //   Citation: "Proceedings on Privacy Enhancing Technologies, 2017(4)"
    //                                                           ^--- comma
    //
    // Pattern: optionally consume a preceding capital-letter title fragment,
    // then match the journal name followed by year(issue) with whitespace (not comma).
    //
    // `[^\[.]*?` allows the prefix to span newlines (for wrapped titles) while
    // still stopping at:
    //   - `.` (periods)  → prevents crossing sentence boundaries in citation text
    //   - `[` (brackets) → prevents matching across IEEE reference markers like [1]
    //
    // This correctly handles:
    //   • Same-line:   "QUICstep: … circumvention Proceedings on Privacy … 2026(1)"
    //   • Multi-line:  "QUICstep: … circumvention\nProceedings on Privacy … 2026(1)"
    //   • Even-page:   "Proceedings on Privacy Enhancing Technologies 2026(1)"  (no prefix)
    static POPETS_HEADER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(?:[A-Z][^\[.]*?)?Proceedings on Privacy Enhancing Technologies\s+\d{4}\(\d+\)",
        )
        .unwrap()
    });

    // A running page-number footer (e.g. a bare "14") that some PDF text
    // extractors — confirmed with MuPDF, this project's production
    // backend — place on its own line, blank lines on either side, right
    // in the middle of a reference that wraps across a page boundary:
    //
    //   [1] Jordan T. Whitfield and Priya N. Ramachandran. Toward a
    //   framework-informed qualitative research approach: Guidelines
    //
    //   14
    //
    //   for ensuring the safety and promoting the resilience of re-
    //   search participants. Qualitative Research in Sociology, ...
    //
    // Left unstripped, the segmenter treats the isolated "14" line as a
    // paragraph break inside reference [1], and the back half ("ensuring
    // the safety...") comes out as its own orphaned segment with no
    // author/title at all — a silent, empty-title "reference" that can
    // never resolve against any database. No legitimate reference,
    // title, or author line is ever *just* a bare 1-3 digit number, so
    // stripping this unconditionally is safe (capped at 3 digits so a
    // genuine 4-digit year alone on a line — vanishingly rare, but
    // possible — is never touched).
    static STANDALONE_PAGE_NUMBER: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?m)^[ \t]*\d{1,3}[ \t]*$").unwrap());

    let mut result = USENIX_HEADER.replace_all(text, "\n").to_string();
    result = USENIX_ASSOC_ONLY.replace_all(&result, "\n").to_string();
    result = IEEE_HEADER.replace_all(&result, "\n").to_string();
    result = NDSS_HEADER.replace_all(&result, "\n").to_string();
    result = CCS_HEADER.replace_all(&result, "\n").to_string();
    result = ACM_CONF_HEADER.replace_all(&result, "\n").to_string();
    result = ACM_AUTHOR_HEADER.replace_all(&result, "\n").to_string();
    result = ANON_HEADER.replace_all(&result, "").to_string();
    result = THESIS_RUNNING_HEADER.replace_all(&result, "\n").to_string();
    result = ACM_PLACEHOLDER_HEADER
        .replace_all(&result, "\n")
        .to_string();
    result = POPETS_HEADER.replace_all(&result, "\n").to_string();
    result = STANDALONE_PAGE_NUMBER.replace_all(&result, "").to_string();

    result
}

/// Split a references section into individual reference strings.
///
/// Tries multiple segmentation strategies in order:
/// 1. IEEE style: `[1]`, `[2]`, etc.
/// 2. Numbered list: `1.`, `2.`, etc. (sequential starting from 1)
/// 3. AAAI/ACM author-year with semicolons
/// 4. Springer/Nature: lines starting with uppercase + `(YYYY)` pattern
/// 5. Fallback: double-newline splitting
pub fn segment_references(ref_text: &str) -> Vec<String> {
    segment_references_with_config(ref_text, &ParsingConfig::default())
}

/// Run all segmentation strategies and return all valid results.
///
/// This function is used by the scoring system to evaluate all possible
/// segmentation approaches before selecting the best one.
pub fn segment_references_all_strategies(
    ref_text: &str,
    config: &ParsingConfig,
) -> Vec<SegmentationResult> {
    let ref_text = strip_page_headers(ref_text);
    let ref_text = ref_text.as_str();
    let mut results = Vec::new();

    // Strategy 1: IEEE
    if let Some(refs) = try_ieee_with_config(ref_text, config) {
        results.push(SegmentationResult {
            strategy: SegmentationStrategy::Ieee,
            references: refs,
        });
    }

    // Strategy 2: Numbered
    if let Some(refs) = try_numbered_with_config(ref_text, config) {
        results.push(SegmentationResult {
            strategy: SegmentationStrategy::Numbered,
            references: refs,
        });
    }

    // Strategies 3-5 below have no explicit per-reference list marker, so
    // their segments are unnumbered and fall back to positional numbering.

    // Strategy 3a: AAAI
    if let Some(refs) = try_aaai(ref_text) {
        results.push(SegmentationResult {
            strategy: SegmentationStrategy::Aaai,
            references: refs.into_iter().map(Segment::unnumbered).collect(),
        });
    }

    // Strategy 3b: NeurIPS
    if let Some(refs) = try_neurips(ref_text) {
        results.push(SegmentationResult {
            strategy: SegmentationStrategy::Neurips,
            references: refs.into_iter().map(Segment::unnumbered).collect(),
        });
    }

    // Strategy 3c: ML Full Name
    if let Some(refs) = try_ml_full_name(ref_text) {
        results.push(SegmentationResult {
            strategy: SegmentationStrategy::MlFullName,
            references: refs.into_iter().map(Segment::unnumbered).collect(),
        });
    }

    // Strategy 4: Springer/Nature
    if let Some(refs) = try_springer_nature(ref_text) {
        results.push(SegmentationResult {
            strategy: SegmentationStrategy::SpringerNature,
            references: refs.into_iter().map(Segment::unnumbered).collect(),
        });
    }

    // Strategy 5: Fallback (always succeeds)
    let fallback_refs = fallback_double_newline_with_config(ref_text, config);
    if !fallback_refs.is_empty() {
        results.push(SegmentationResult {
            strategy: SegmentationStrategy::Fallback,
            references: fallback_refs.into_iter().map(Segment::unnumbered).collect(),
        });
    }

    results
}

/// Config-aware version of [`segment_references`].
///
/// Uses a scoring-based approach to select the best segmentation strategy.
/// All strategies are run and scored based on quality metrics (coverage,
/// completeness, consistency, specificity). The highest-scoring result is
/// returned.
pub(crate) fn segment_references_with_config(
    ref_text: &str,
    config: &ParsingConfig,
) -> Vec<String> {
    segment_references_numbered_with_config(ref_text, config)
        .into_iter()
        .map(|s| s.text)
        .collect()
}

/// Like [`segment_references_with_config`], but preserves each segment's
/// explicit list number (`[N]` / `N.`) when the winning strategy provides one.
///
/// Callers use the carried number as the reference's `original_number` so the
/// reported number matches the paper rather than the segment's position — the
/// latter drifts whenever a segment is dropped or merged.
pub(crate) fn segment_references_numbered_with_config(
    ref_text: &str,
    config: &ParsingConfig,
) -> Vec<Segment> {
    use crate::scoring::select_best_segmentation;

    let all_results = segment_references_all_strategies(ref_text, config);

    if all_results.is_empty() {
        return Vec::new();
    }

    // Use configured weights or defaults
    let weights = config.scoring_weights();

    // Strip headers for scoring (same preprocessing as in segment_references_all_strategies)
    let preprocessed = strip_page_headers(ref_text);

    let Some(chosen) = select_best_segmentation(all_results, &preprocessed, config, &weights)
    else {
        return Vec::new();
    };

    if std::env::var("HALLUCINATOR_DEBUG_STRIP").is_ok() {
        eprintln!(
            "=== CHOSEN STRATEGY: {:?}, {} refs ===",
            chosen.strategy,
            chosen.references.len()
        );
    }

    // The prose-drop filter (`looks_like_reference`) exists to discard appendix
    // text that leaked past the section-end detector and got chunked by the
    // double-newline fallback. Explicitly-numbered strategies (IEEE, Numbered)
    // split on a sequential `[N]`/`N.` run, so every segment between two
    // consecutive markers is a real reference by construction. Running the
    // heuristic filter over them only risks false-drops — e.g. a URL-only
    // citation whose link got space-mangled in PDF extraction — and a dropped
    // segment used to shift every later reference's position-based number by
    // one. So we trust numbered strategies and only filter the rest.
    let skip_prose_filter = matches!(
        chosen.strategy,
        SegmentationStrategy::Ieee | SegmentationStrategy::Numbered
    );

    chosen
        .references
        .into_iter()
        .filter(|s| skip_prose_filter || looks_like_reference(&s.text))
        .collect()
}

/// Decide whether a segment produced by the segmenters is plausibly an
/// academic reference. Drops body text that snuck into the references
/// section because the section-end detector (`END_RE` above) missed an
/// appendix header and the segmenter dutifully chunked the appendix
/// prose into pseudo-references.
///
/// Two cheap signals — both required:
/// 1. **Punctuation prefix**: real refs always start with a letter,
///    digit, bullet, em-dash, or quote — never a comma, semicolon,
///    period, or bang. Segments leading with those are column-break
///    artifacts (e.g., a continuation line that got split off when
///    the segmenter saw a stray period before it).
/// 2. **Academic marker**: any ref ≥100 chars almost always carries a
///    year, DOI, arXiv ID, URL, or recognisable venue keyword. Body
///    paragraphs from appendix sections — theorems, hybrid games,
///    figure captions, experimental setups — rarely do. Short
///    segments are exempt so legitimate URL-only refs ("guac.
///    https://guac.sh/") and short standards ("RFC 5246") still pass.
fn looks_like_reference(seg: &str) -> bool {
    let trimmed = seg.trim();
    let Some(first) = trimmed.chars().next() else {
        return false;
    };

    // Punctuation-prefix guard
    if matches!(first, ',' | ';' | '!' | '.') {
        return false;
    }

    // Length-gated academic-marker check
    if trimmed.chars().count() < 100 {
        return true;
    }

    static ACADEMIC_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(concat!(
            // 4-digit year (1900-2099)
            r"\b(?:19|20)\d{2}\b|",
            // 2-digit year preceded by an apostrophe (EUROCRYPT '24)
            r"['\u{2018}\u{2019}]\d{2}\b|",
            // DOI prefix or doi.org URL
            r"(?i)\b(?:doi\.org/|10\.\d{4,9}/)|",
            // arXiv identifier
            r"(?i)\barxiv[:\.]|",
            // Any URL
            r"https?://|",
            // Common venue cues — case-insensitive
            r"(?i)\b(?:",
            r"in\s+(?:proc|proceedings)|proceedings\s+of|",
            r"trans\.\s|journal\s+of|workshop\s+on|",
            r"symposium\s+on|conference\s+on|",
            r"usenix|ndss|s&p|crypto|eurocrypt|",
            r"acm\s+(?:trans|conference|sigsac)|ieee\s+(?:trans|conference|symposium)|",
            r"rfc\s*\d+|iso[/\s\-]?\d+",
            r")\b",
        ))
        .unwrap()
    });

    ACADEMIC_RE.is_match(trimmed)
}

fn try_ieee_with_config(ref_text: &str, config: &ParsingConfig) -> Option<Vec<Segment>> {
    // Match [1], [2], etc. at start of string, after newline, period, or closing bracket
    // - Start/newline: standard IEEE format
    // - Period: handles PDFs where text extraction doesn't preserve newlines
    // - Closing bracket `]`: handles ACM format where DOIs end with `]` before next ref `[N]`
    // - Digit: handles refs ending with year/page number directly before `[N]`
    static RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?m)(?:^|\n|[.\]0-9])\s*\[(\d+)\]\s*").unwrap());

    let re = config.ieee_segment_re.as_ref().unwrap_or(&RE);
    // Capture both the match span (for slicing) and group 1 (the `[N]` number,
    // which we propagate so reported numbers track the paper, not list order).
    let matches: Vec<_> = re.captures_iter(ref_text).collect();
    if matches.len() < 3 {
        return None;
    }

    // Extract the captured numbers to check sequentiality
    // This prevents matching years like [2017], [2020] in author-year citations
    let first_nums: Vec<i64> = matches
        .iter()
        .take(5)
        .filter_map(|c| c.get(1)?.as_str().parse().ok())
        .collect();

    // First IEEE reference should be [1]
    if first_nums.is_empty() || first_nums[0] != 1 {
        return None;
    }

    // Numbers should be sequential: [1], [2], [3], ...
    let is_sequential = first_nums.windows(2).all(|w| w[1] == w[0] + 1);
    if !is_sequential {
        return None;
    }

    let mut refs = Vec::new();
    for i in 0..matches.len() {
        let cur = matches[i].get(0).unwrap();
        let start = cur.end();
        let end = if i + 1 < matches.len() {
            // Check if the next match starts with a digit (from prev ref's DOI)
            // If so, include that digit in the current reference
            let next = matches[i + 1].get(0).unwrap();
            let next_start = next.start();
            // If match starts with a digit (e.g., "0[3]" from DOI ending in ...0),
            // the digit belongs to the current reference
            if let Some(first_char) = next.as_str().chars().next() {
                if first_char.is_ascii_digit() {
                    next_start + 1 // Include the digit in current ref
                } else {
                    next_start
                }
            } else {
                next_start
            }
        } else {
            ref_text.len()
        };
        let content = ref_text[start..end].trim();
        if !content.is_empty() {
            // Propagate the explicit `[N]` so the reference reports its true
            // paper number even if it is later filtered or merged.
            let number = matches[i].get(1).and_then(|m| m.as_str().parse().ok());
            refs.push(match number {
                Some(n) => Segment::numbered(content.to_string(), n),
                None => Segment::unnumbered(content.to_string()),
            });
        }
    }
    Some(refs)
}

fn try_numbered_with_config(ref_text: &str, config: &ParsingConfig) -> Option<Vec<Segment>> {
    // Match 1-3 digit numbers only (not 4-digit years like 2018, 2024)
    // Papers rarely have 1000+ references, so this is a safe constraint
    static RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?m)(?:^|\n)\s*(\d{1,3})\.\s+").unwrap());

    let re = config.numbered_segment_re.as_ref().unwrap_or(&RE);
    // Capture both the match span and group 1 (the `N.` number) so we can
    // propagate the explicit list number alongside each segment.
    let matches: Vec<_> = re.captures_iter(ref_text).collect();
    if matches.len() < 3 {
        return None;
    }

    // Extract the captured numbers to check sequentiality
    // When using a custom regex, we still need capture group 1 for numbers
    let first_nums: Vec<i64> = matches
        .iter()
        .take(5)
        .filter_map(|c| c.get(1)?.as_str().parse().ok())
        .collect();

    if first_nums.is_empty() || first_nums[0] != 1 {
        return None;
    }

    let is_sequential = first_nums.windows(2).all(|w| w[1] == w[0] + 1);

    if !is_sequential {
        return None;
    }

    let mut refs = Vec::new();
    for i in 0..matches.len() {
        let cur = matches[i].get(0).unwrap();
        let start = cur.end();
        let end = if i + 1 < matches.len() {
            matches[i + 1].get(0).unwrap().start()
        } else {
            ref_text.len()
        };
        let content = ref_text[start..end].trim();
        if !content.is_empty() {
            let number = matches[i].get(1).and_then(|m| m.as_str().parse().ok());
            refs.push(match number {
                Some(n) => Segment::numbered(content.to_string(), n),
                None => Segment::unnumbered(content.to_string()),
            });
        }
    }
    Some(refs)
}

fn try_aaai(ref_text: &str) -> Option<Vec<String>> {
    // Surname chars: ASCII letters + common diacritics (Latin Extended)
    let sc = r"[a-zA-Z\u{00C0}-\u{024F}\u{00E4}\u{00F6}\u{00FC}\u{00DF}\u{00E8}\u{00E9}]";

    // AAAI pattern: end of previous ref (lowercase/digit/paren/CAPS/slash). + newline
    // + optional page number line + Surname, I. (next ref start)
    // Rust regex doesn't support look-ahead, so we match without (?!In\s) and filter in code
    let re_pattern = format!(
        r"([a-z0-9)/]|[A-Z]{{2}})\.\n(?:\d{{1,4}}\n)?\s*({}{}+(?:[ \-]{}+)?,\s+[A-Z]\.)",
        r"[A-Z\u{00C0}-\u{024F}]", sc, sc,
    );
    let re = Regex::new(&re_pattern).unwrap();

    // Secondary pattern for organization/non-standard authors: any text followed by ". Year."
    // Uses lazy matching to find the shortest author block before a year.
    // Handles: lowercase orgs (noyb), orgs with digits (FORCE11), dashes, etc.
    let org_re = Regex::new(
        r"([a-z0-9)/]|[A-Z]{2})\.\n(?:\d{1,4}\n)?\s*(.{2,200}?\.\s+(?:19|20)\d{2}[a-z]?\.)",
    )
    .unwrap();

    // Collect boundary matches from both patterns
    struct Boundary {
        prefix_end: usize,
        ref_start: usize,
    }

    let mut boundaries: Vec<Boundary> = Vec::new();

    // Primary pattern matches (Surname, I.)
    for caps in re.captures_iter(ref_text) {
        let surname = caps.get(2).unwrap().as_str();
        if surname.starts_with("In ") {
            continue;
        }
        boundaries.push(Boundary {
            prefix_end: caps.get(1).unwrap().end(),
            ref_start: caps.get(2).unwrap().start(),
        });
    }

    // Organization / general year-based boundary matches
    for caps in org_re.captures_iter(ref_text) {
        let author_block = caps.get(2).unwrap().as_str();
        // Skip venue-like patterns (not author names)
        if author_block.starts_with("In ") || author_block.starts_with("in ") {
            continue;
        }
        boundaries.push(Boundary {
            prefix_end: caps.get(1).unwrap().end(),
            ref_start: caps.get(2).unwrap().start(),
        });
    }

    // Sort by position and deduplicate overlapping boundaries
    boundaries.sort_by_key(|b| b.ref_start);
    boundaries.dedup_by(|a, b| {
        // If two boundaries overlap (ref_start within 10 chars), keep the earlier one
        (a.ref_start as isize - b.ref_start as isize).unsigned_abs() < 10
    });

    if boundaries.len() < 3 {
        return None;
    }

    let mut refs = Vec::new();

    // First reference: everything before the first boundary
    let first_ref = ref_text[..boundaries[0].prefix_end].trim();
    if !first_ref.is_empty() && first_ref.len() > 20 {
        refs.push(first_ref.to_string());
    }

    // Remaining references
    for i in 0..boundaries.len() {
        let start = boundaries[i].ref_start;
        let end = if i + 1 < boundaries.len() {
            boundaries[i + 1].prefix_end
        } else {
            ref_text.len()
        };
        let content = ref_text[start..end].trim();
        if !content.is_empty() {
            refs.push(content.to_string());
        }
    }
    Some(refs)
}

fn try_neurips(ref_text: &str) -> Option<Vec<String>> {
    // NeurIPS/ML format: "I. Surname and I. Surname. Title. Venue, Year."
    // Split at ". \n I. Surname" boundaries
    static RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"(\.\s*)\n+([A-Z]\.(?:\s*[A-Z]\.)?\s+[A-Z][a-zA-Z\u{00C0}-\u{024F}\-]+(?:\s+and\s+[A-Z]\.|,\s+[A-Z]\.))",
        )
        .unwrap()
    });

    let matches: Vec<_> = RE.find_iter(ref_text).collect();
    if matches.len() < 5 {
        return None;
    }

    let mut refs = Vec::new();

    // First reference: everything before the first boundary
    let first_end = matches[0].start()
        + RE.captures(&ref_text[matches[0].start()..])
            .and_then(|c| c.get(1))
            .map(|m| m.end())
            .unwrap_or(0);
    let first_ref = ref_text[..first_end].trim();
    if !first_ref.is_empty() && first_ref.len() > 20 {
        refs.push(first_ref.to_string());
    }

    // Each subsequent reference starts at the second capture group
    for i in 0..matches.len() {
        let caps = RE.captures(&ref_text[matches[i].start()..]).unwrap();
        let ref_start = matches[i].start() + caps.get(2).unwrap().start();
        let ref_end = if i + 1 < matches.len() {
            let next_caps = RE.captures(&ref_text[matches[i + 1].start()..]).unwrap();
            matches[i + 1].start() + next_caps.get(1).unwrap().end()
        } else {
            ref_text.len()
        };
        let content = ref_text[ref_start..ref_end].trim();
        if !content.is_empty() {
            refs.push(content.to_string());
        }
    }

    Some(refs)
}

fn try_ml_full_name(ref_text: &str) -> Option<Vec<String>> {
    // ML papers with full author names or initials
    // Boundaries: year/URL end + period + newline + author name pattern
    static RE: Lazy<Regex> = Lazy::new(|| {
        // Pattern handles four author formats:
        // 1. Full names: "Eva E Stüeken," / "William E Schiesser." / "Randall J. LeVeque."
        // 2. Initials with periods: "E. Pardoux," / "E. Pardoux and A." / "V. V. Jikov,"
        // 3. Abbreviated initials: "MM Locarnini," / "HE Garcia," (2-3 caps without periods)
        // 4. ALL CAPS first name: "PHILIPPE Courtier," (4+ caps followed by mixed-case surname)
        //
        // Terminators: comma (multi-author), period (single-author/end), " and" (co-author)
        Regex::new(
            r"((?:(?:19|20)\d{2}[a-z]?|html|pdf)\.\n+)((?:[A-Z][a-z]+(?:\s+[A-Z](?:\.|[a-z]+)?)?\s+[A-Z][a-zA-Z\u{00C0}-\u{024F}\-]+|[A-Z]\.(?:\s*[A-Z]\.)?\s+[A-Z][a-zA-Z\u{00C0}-\u{024F}\-]+|[A-Z]{2,3}\s+[A-Z][a-zA-Z\u{00C0}-\u{024F}\-]+|[A-Z]{4,}\s+[A-Z][a-z][a-zA-Z\u{00C0}-\u{024F}\-]*)(?:[,.]| and ))",
        )
        .unwrap()
    });

    let matches: Vec<_> = RE.find_iter(ref_text).collect();
    if matches.len() < 5 {
        return None;
    }

    let mut refs = Vec::new();

    // First reference: everything before the first boundary
    let first_end = matches[0].start()
        + RE.captures(&ref_text[matches[0].start()..])
            .and_then(|c| c.get(1))
            .map(|m| m.end())
            .unwrap_or(0);
    let first_ref = ref_text[..first_end].trim();
    if !first_ref.is_empty() && first_ref.len() > 20 {
        refs.push(first_ref.to_string());
    }

    // Each subsequent reference starts at the second capture group (author name)
    for i in 0..matches.len() {
        let caps = RE.captures(&ref_text[matches[i].start()..]).unwrap();
        let ref_start = matches[i].start() + caps.get(2).unwrap().start();
        let ref_end = if i + 1 < matches.len() {
            let next_caps = RE.captures(&ref_text[matches[i + 1].start()..]).unwrap();
            matches[i + 1].start() + next_caps.get(1).unwrap().end()
        } else {
            ref_text.len()
        };
        let content = ref_text[ref_start..ref_end].trim();
        if !content.is_empty() {
            refs.push(content.to_string());
        }
    }

    Some(refs)
}

fn try_springer_nature(ref_text: &str) -> Option<Vec<String>> {
    static LINE_START_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[A-Z]").unwrap());
    static PURE_NUMBER_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\d+$").unwrap());
    static YEAR_PAREN_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\(\d{4}[a-z]?\)").unwrap());
    static TRAILING_PAGENUM_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\n+\d+\s*$").unwrap());

    let lines: Vec<&str> = ref_text.split('\n').collect();
    let mut ref_starts = Vec::new();
    let mut current_pos: usize = 0;

    for line in &lines {
        let trimmed = line.trim();
        if !line.is_empty()
            && LINE_START_RE.is_match(line)
            && !PURE_NUMBER_RE.is_match(trimmed)
            && YEAR_PAREN_RE.is_match(line)
        {
            ref_starts.push(current_pos);
        }
        current_pos += line.len() + 1; // +1 for newline
    }

    if ref_starts.len() < 5 {
        return None;
    }

    let mut refs = Vec::new();
    for i in 0..ref_starts.len() {
        let start = ref_starts[i];
        let end = if i + 1 < ref_starts.len() {
            ref_starts[i + 1]
        } else {
            ref_text.len()
        };
        let content = &ref_text[start..end];
        // Remove trailing page number
        let content = TRAILING_PAGENUM_RE.replace(content, "");
        let content = content.trim();
        if !content.is_empty() && content.len() > 20 {
            refs.push(content.to_string());
        }
    }
    Some(refs)
}

fn fallback_double_newline_with_config(ref_text: &str, config: &ParsingConfig) -> Vec<String> {
    static RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\n\s*\n").unwrap());

    let re = config.fallback_segment_re.as_ref().unwrap_or(&RE);
    re.split(ref_text)
        .map(|p| p.trim())
        .filter(|p| !p.is_empty() && p.len() > 20)
        .map(|p| p.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ieee_segments_carry_their_bracket_number() {
        // IEEE segments must report the `[N]` parsed from the text, so the
        // number is correct even if the list isn't contiguous in our output.
        let text = "[1] A. Author. First paper title here. 2021.\n\
                    [2] B. Author. Second paper title here. 2022.\n\
                    [3] C. Author. Third paper title here. 2023.";
        let cfg = ParsingConfig::default();
        let segs = segment_references_numbered_with_config(text, &cfg);
        let nums: Vec<Option<usize>> = segs.iter().map(|s| s.number).collect();
        assert_eq!(nums, vec![Some(1), Some(2), Some(3)]);
    }

    #[test]
    fn test_ieee_offbyone_filter_does_not_renumber() {
        // Regression for the TUI off-by-one bug. Reference [3] here is a
        // URL-only citation whose link is space-mangled by PDF extraction, so
        // the prose-drop heuristic (`looks_like_reference`) used to discard it.
        // Dropping a middle segment then shifted every later reference's
        // position-based number down by one ([4] reported as [3], etc.).
        //
        // Explicitly-numbered IEEE segments must (a) survive — the filter is
        // skipped for numbered strategies — and (b) keep their true `[N]`.
        let mangled_url_ref = "SecurityWeek. News Vulnerabilities. \
            https : / / www . securityweek . com / category / vulnerabilities / \
            with extra padding text to push this segment past one hundred chars.";
        assert!(
            mangled_url_ref.chars().count() >= 100 && !looks_like_reference(mangled_url_ref),
            "test fixture must be a segment the prose filter would drop",
        );

        let text = format!(
            "[1] A. Author. Some real paper title. In Proc. IEEE Conf., 2021.\n\
             [2] B. Author. Another real paper title. In Proc. ACM Conf., 2022.\n\
             [3] {mangled_url_ref}\n\
             [4] D. Author. Fourth real paper title. In Proc. USENIX, 2024.\n\
             [5] E. Author. Fifth real paper title. In Proc. NDSS, 2025."
        );
        let cfg = ParsingConfig::default();
        let segs = segment_references_numbered_with_config(&text, &cfg);

        // All five references kept, each reporting its true bracket number.
        let nums: Vec<Option<usize>> = segs.iter().map(|s| s.number).collect();
        assert_eq!(nums, vec![Some(1), Some(2), Some(3), Some(4), Some(5)]);
    }

    #[test]
    fn test_ieee_merge_keeps_downstream_numbers_aligned() {
        // When a boundary is missed and two refs merge into one segment, the
        // merged segment keeps the first ref's number and every later segment
        // still reports its true `[N]` — no cascading off-by-one. (The IEEE
        // sequentiality guard only inspects the first five numbers, so the
        // missed boundary must come later, exactly as it does in real PDFs.)
        //
        // Here the `[6]` boundary is preceded by a letter ("text [6]") so it
        // lacks an accepted anchor char and merges into [5]; [7] must still
        // report 7, not the segment count (6).
        let text = "[1] A. Author. First paper title here, 2021.\n\
                    [2] B. Author. Second paper title here, 2022.\n\
                    [3] C. Author. Third paper title here, 2023.\n\
                    [4] D. Author. Fourth paper title here, 2024.\n\
                    [5] E. Author. Fifth paper title here, 2025 trailing text [6] F. Author. Sixth merged, 2025.\n\
                    [7] G. Author. Seventh paper title here, 2026.";
        let cfg = ParsingConfig::default();
        let segs = segment_references_numbered_with_config(text, &cfg);
        let nums: Vec<usize> = segs.iter().filter_map(|s| s.number).collect();
        // The last reported number must be the real last bracket, [7],
        // never the segment count (6 after the merge).
        assert_eq!(segs.len(), 6, "expected one merged segment");
        assert_eq!(nums.last(), Some(&7));
        // Numbers strictly increasing and within the real bracket range.
        assert!(nums.windows(2).all(|w| w[1] > w[0]));
        assert!(nums.iter().all(|&n| n <= 7));
    }

    #[test]
    fn test_find_references_section_basic() {
        let text = "Some content here.\n\nReferences\n\n[1] First ref.\n[2] Second ref.\n";
        let section = find_references_section(text).unwrap();
        assert!(section.contains("[1] First ref."));
        assert!(section.contains("[2] Second ref."));
    }

    #[test]
    fn test_find_references_section_with_appendix() {
        let text = "Body.\n\nReferences\n\n[1] Ref one.\n\nAppendix A\n\nExtra stuff.";
        let section = find_references_section(text).unwrap();
        assert!(section.contains("[1] Ref one."));
        assert!(!section.contains("Extra stuff"));
    }

    #[test]
    fn test_find_references_section_with_analysis_appendix() {
        // Test "A\nANALYSIS" pattern (common in NeurIPS/ICLR papers)
        let text = "Body.\n\nReferences\n\n[1] Ref one.\n[2] Ref two.\n\nA\nANALYSIS OF GRADIENTS\n\nMath stuff.";
        let section = find_references_section(text).unwrap();
        assert!(section.contains("[1] Ref one."));
        assert!(section.contains("[2] Ref two."));
        assert!(
            !section.contains("ANALYSIS"),
            "Should truncate at A\\nANALYSIS boundary"
        );
        assert!(!section.contains("Math stuff"));
    }

    #[test]
    fn test_find_references_section_with_arbitrary_appendix_title() {
        // Regression: confirmed via a real production PDF. The curated
        // single-letter-appendix keyword list (Appendix, Proofs,
        // Datasets, Analysis, ...) missed a qualitative-research paper's
        // appendix title entirely, letting 250+ appendix bullet points
        // and paragraphs leak into the references section — which the
        // Fallback segmentation strategy then chopped into hundreds of
        // fake, empty-title "references" that could never resolve
        // against any database.
        let text = concat!(
            "Body.\n\nReferences\n\n[1] Ref one.\n[2] Ref two.\n\n",
            "A\n",
            "Overview of Interview Site Selection\n",
            "and Recruitment Criteria\n\n",
            "Sponsoring Bodies\n\nSponsor 1\nSponsor 2\n",
        );
        let section = find_references_section(text).unwrap();
        assert!(section.contains("[1] Ref one."));
        assert!(section.contains("[2] Ref two."));
        assert!(
            !section.contains("Overview of Interview Site Selection"),
            "Should truncate at the arbitrary-topic appendix heading: {section:?}"
        );
        assert!(!section.contains("Sponsor 1"));
    }

    #[test]
    fn test_find_references_section_with_detailed_appendix() {
        // Test "A\nDetailed" pattern
        let text =
            "Body.\n\nReferences\n\n[1] Ref one.\n\nA\nDetailed Benchmark Results\n\nTables here.";
        let section = find_references_section(text).unwrap();
        assert!(section.contains("[1] Ref one."));
        assert!(
            !section.contains("Detailed"),
            "Should truncate at A\\nDetailed boundary"
        );
        assert!(!section.contains("Tables here"));
    }

    #[test]
    fn test_segment_ieee() {
        let text = "\n[1] First reference text here.\n[2] Second reference text here.\n[3] Third reference.\n";
        let refs = segment_references(text);
        assert_eq!(refs.len(), 3);
        assert!(refs[0].starts_with("First"));
        assert!(refs[1].starts_with("Second"));
    }

    #[test]
    fn test_segment_numbered() {
        let text = "1. First ref content here that is long enough.\n2. Second ref content here that is long enough.\n3. Third ref content.\n4. Fourth ref.\n5. Fifth ref.\n";
        let refs = segment_references(text);
        assert!(refs.len() >= 3);
        assert!(refs[0].starts_with("First"));
    }

    #[test]
    fn test_segment_fallback() {
        let text = "This is a long enough reference paragraph one.\n\nThis is a long enough reference paragraph two.\n\nShort.\n\nThis is a long enough reference paragraph three.";
        let refs = segment_references(text);
        assert_eq!(refs.len(), 3); // "Short." is filtered out (len <= 20)
    }

    #[test]
    fn test_find_references_bibliography() {
        let text = "Body.\n\nBibliography\n\nSome refs here.\n";
        let section = find_references_section(text).unwrap();
        assert!(section.contains("Some refs here."));
    }

    #[test]
    fn test_find_references_running_header_bibliography() {
        // Simulate a thesis where "Bibliography" appears as the section heading
        // on the first page, then "BIBLIOGRAPHY" as a running header on subsequent pages.
        let text = concat!(
            "Body text.\n\n",
            "Bibliography\n\n",
            "[1] Author A. Title one. In Conf, 2020.\n",
            "[2] Author B. Title two. In Conf, 2021.\n",
            "[3] Author C. Title three. In Conf, 2022.\n\n",
            "BIBLIOGRAPHY\n\n",
            "[4] Author D. Title four. In Conf, 2023.\n",
            "[5] Author E. Title five. In Conf, 2024.\n\n",
            "BIBLIOGRAPHY\n\n",
            "[6] Author F. Title six. In Conf, 2025.\n",
        );
        let section = find_references_section(text).unwrap();
        // Should capture ALL references, not just [6] from the last running header
        assert!(section.contains("[1]"));
        assert!(section.contains("[6]"));
    }

    // ── Config-aware tests ──

    #[test]
    fn test_find_section_custom_header_re() {
        let config = crate::ParsingConfigBuilder::new()
            .section_header_regex(r"(?i)\n\s*Literatur\s*\n")
            .build()
            .unwrap();
        let text = "Body.\n\nLiteratur\n\nRef A.\nRef B.\n";
        let section = find_references_section_with_config(text, &config).unwrap();
        assert!(section.contains("Ref A."));
    }

    #[test]
    fn test_find_section_custom_end_re() {
        let config = crate::ParsingConfigBuilder::new()
            .section_end_regex(r"(?i)\n\s*Anhang")
            .build()
            .unwrap();
        let text = "Body.\n\nReferences\n\nRef one.\n\nAnhang\n\nExtra.";
        let section = find_references_section_with_config(text, &config).unwrap();
        assert!(section.contains("Ref one."));
        assert!(!section.contains("Extra"));
    }

    #[test]
    fn test_find_section_custom_fallback_fraction() {
        let config = crate::ParsingConfigBuilder::new()
            .fallback_fraction(0.5)
            .build()
            .unwrap();
        // No header → fallback returns last 50%
        let text = "AAAA BBBB CCCC DDDD";
        let section = find_references_section_with_config(text, &config).unwrap();
        // Should get roughly the last half
        assert!(section.len() <= text.len() / 2 + 2);
    }

    #[test]
    fn test_segment_custom_ieee_regex() {
        let config = crate::ParsingConfigBuilder::new()
            .ieee_segment_regex(r"\n\s*<<(\d+)>>\s*")
            .build()
            .unwrap();
        let text = "\n<<1>> First ref text.\n<<2>> Second ref text.\n<<3>> Third ref.\n";
        let refs = segment_references_with_config(text, &config);
        assert_eq!(refs.len(), 3);
        assert!(refs[0].starts_with("First"));
    }

    #[test]
    fn test_segment_aaai_basic() {
        // Standard AAAI format: "Surname, I. Year. Title. Venue."
        let text = concat!(
            "Adams, B.; and Clark, D. 2019. First Paper With a Long Title.\n",
            "In Proceedings of CHI. Glasgow, UK.\n",
            "Baker, E. 2020. Second Paper With Another Long Title.\n",
            "In Proceedings of CSCW. Virtual.\n",
            "Carter, F.; and Davis, G. 2021. Third Paper About Something.\n",
            "In Proceedings of USENIX. Boston.\n",
            "Evans, H. 2022. Fourth Paper On Some Topic Here.\n",
            "In Proceedings of NeurIPS. New Orleans.\n",
        );
        let refs = segment_references(text);
        assert!(
            refs.len() >= 4,
            "Expected >= 4 refs, got {}: {:?}",
            refs.len(),
            refs
        );
        assert!(refs[0].contains("Adams"));
        assert!(refs[1].contains("Baker"));
        assert!(refs[2].contains("Carter"));
        assert!(refs[3].contains("Evans"));
    }

    #[test]
    fn test_segment_aaai_in_venue_not_boundary() {
        // "In Proceedings..." after a period-newline should NOT be treated as a boundary.
        // This tests that the "In " exclusion filter works.
        let text = concat!(
            "Adams, B. 2019. First Paper With a Long Title.\n",
            "In Proceedings of CHI. Glasgow.\n",
            "Baker, E. 2020. Second Paper With a Long Title.\n",
            "In Proceedings of CSCW. Virtual.\n",
            "Carter, F. 2021. Third Paper About Something.\n",
            "In Proceedings of USENIX. Boston.\n",
            "Davis, G. 2022. Fourth Paper On Some Topic.\n",
            "In Proceedings of NeurIPS. New Orleans.\n",
        );
        let refs = segment_references(text);
        // Should be 4 refs, not 8 (venues should not split)
        assert_eq!(
            refs.len(),
            4,
            "Venues should not create false boundaries: {:?}",
            refs
        );
    }

    #[test]
    fn test_segment_aaai_org_with_digits() {
        // FORCE11 has digits — should be detected as a boundary
        let text = concat!(
            "Smith, J.; and Jones, K. 2020. Some Long Title About Neural Networks.\n",
            "In Proceedings of ICML. Montreal, Canada.\n",
            "Taylor, R. 2019. Another Paper Title That Is Long Enough.\n",
            "In Conference on AI. New York.\n",
            "FORCE11. 2020. The FAIR Data Principles and Guidelines.\n",
            "https://force11.org/info/the-fair-data-principles/.\n",
            "Wilson, M.; and Brown, A. 2021. Yet Another Paper With a Title.\n",
            "In NeurIPS. Virtual.\n",
        );
        let refs = segment_references(text);
        // Should have 4 refs, not 3 (FORCE11 should be separate)
        assert!(
            refs.len() >= 4,
            "Expected >= 4 refs, got {}: {:?}",
            refs.len(),
            refs
        );
        assert!(refs.iter().any(|r| r.contains("FORCE11")));
    }

    #[test]
    fn test_segment_aaai_lowercase_org() {
        // noyb starts with lowercase — should be detected as a boundary
        let text = concat!(
            "Adams, B.; and Clark, D. 2019. First Paper Long Enough Title.\n",
            "In Proceedings of CHI. Glasgow.\n",
            "Baker, E. 2020. Second Paper With A Long Enough Title.\n",
            "In Proceedings of CSCW. Virtual.\n",
            "noyb \u{2013} European Center for Digital Rights. 2024. Consent Banner Report.\n",
            "https://noyb.eu/.\n",
            "Davis, F. 2021. Third Paper That Has A Long Title.\n",
            "In Proceedings of USENIX. Boston.\n",
        );
        let refs = segment_references(text);
        assert!(
            refs.len() >= 4,
            "Expected >= 4 refs, got {}: {:?}",
            refs.len(),
            refs
        );
        assert!(refs.iter().any(|r| r.contains("noyb")));
    }

    #[test]
    fn test_segment_aaai_url_slash_boundary() {
        // URL ending with / before next author — slash should be valid boundary char
        let text = concat!(
            "Adams, B. 2018. First Paper About Something Important.\n",
            "In Proceedings of AAAI. New Orleans.\n",
            "Baker, E. 2019. Second Paper With Details and More.\n",
            "In Conference on NLP. Florence.\n",
            "Clark, D. 2020. Third Paper With URL at End.\n",
            "https://example.org/paper/.\n",
            "Davis, F. 2021. Fourth Paper After URL Reference.\n",
            "In Proceedings of ACL. Dublin.\n",
        );
        let refs = segment_references(text);
        assert!(
            refs.len() >= 4,
            "Expected >= 4 refs, got {}: {:?}",
            refs.len(),
            refs
        );
    }

    #[test]
    fn test_segment_custom_fallback_regex() {
        let config = crate::ParsingConfigBuilder::new()
            .fallback_segment_regex(r"---+")
            .build()
            .unwrap();
        let text = "First long enough reference text here.---Second long enough reference text here.---Third long enough reference text.";
        // None of the numbered strategies will match, so fallback fires
        let refs = segment_references_with_config(text, &config);
        assert_eq!(refs.len(), 3);
    }

    #[test]
    fn test_segment_ieee_with_usenix_page_header() {
        // Simulates USENIX paper where page header appears between references
        // The header spans two lines: "USENIX Association" and "34th USENIX Security Symposium 2477"
        let text = concat!(
            "[1] First reference with a long enough title here.\n",
            "[2] Second reference also with sufficient content.\n",
            "[3] Third reference ends before page break.\n",
            "USENIX Association\n",
            "34th USENIX Security Symposium    2477\n",
            "[4] Fourth reference starts new page content.\n",
            "[5] Fifth reference continues normally with text.\n",
            "[6] Sixth reference completes the section here.\n",
        );
        let refs = segment_references(text);
        assert_eq!(
            refs.len(),
            6,
            "Should find 6 IEEE refs after stripping header: {:?}",
            refs
        );
        assert!(refs[0].contains("First reference"));
        assert!(refs[3].contains("Fourth reference"));
        assert!(!refs.iter().any(|r| r.contains("USENIX Association")));
    }

    #[test]
    fn test_strip_page_headers_usenix() {
        let text = "some text before\nUSENIX Association\n34th USENIX Security Symposium    2477\nsome text after";
        let stripped = strip_page_headers(text);
        assert!(
            !stripped.contains("USENIX Association"),
            "Should strip USENIX Association: {}",
            stripped
        );
        assert!(
            !stripped.contains("Security Symposium"),
            "Should strip USENIX Security Symposium: {}",
            stripped
        );
        assert!(stripped.contains("some text before"));
        assert!(stripped.contains("some text after"));
    }

    #[test]
    fn test_strip_page_headers_thesis_running_header() {
        // "84\nBIBLIOGRAPHY\n" (page number before header)
        let text = "some text before\n84\nBIBLIOGRAPHY\nsome text after\n";
        let stripped = strip_page_headers(text);
        assert!(
            !stripped.contains("BIBLIOGRAPHY"),
            "Should strip running header: {}",
            stripped
        );
        assert!(stripped.contains("some text before"));
        assert!(stripped.contains("some text after"));

        // "BIBLIOGRAPHY\n85\n" (header before page number)
        let text2 = "some text before\nBIBLIOGRAPHY\n85\nsome text after\n";
        let stripped2 = strip_page_headers(text2);
        assert!(
            !stripped2.contains("BIBLIOGRAPHY"),
            "Should strip running header: {}",
            stripped2
        );

        // Case-insensitive "References" variant
        let text3 = "some text before\n42\nReferences\nsome text after\n";
        let stripped3 = strip_page_headers(text3);
        assert!(
            !stripped3.contains("References"),
            "Should strip References running header: {}",
            stripped3
        );
    }

    #[test]
    fn test_strip_page_headers_typographic_apostrophe_conf_line() {
        // Real acmart header uses U+2019; the ASCII variant must still work.
        for apos in ["\u{2019}", "'", "\u{2018}"] {
            let text = format!(
                "[5] A. Author. 2020. A title that\nASIA CCS {apos}26, June 01\u{2013}05, 2026, Bangalore, India\ncontinues here. In Proc.\n"
            );
            let stripped = strip_page_headers(&text);
            assert!(
                !stripped.contains("Bangalore"),
                "conf header with {apos:?} not stripped: {stripped}"
            );
            assert!(stripped.contains("A title that") && stripped.contains("continues here"));
        }
        // CCS running header with a typographic apostrophe.
        let text = "before\nCCS \u{2019}25\nafter\n";
        assert!(!strip_page_headers(text).contains("CCS"));
    }

    #[test]
    fn test_strip_page_headers_anon_short_author() {
        let text = concat!(
            "[7] B. Writer, C. Coder. 2021. A study of\n",
            "Anon.\n",
            "things. In Proc. of Somewhere.\n",
            "[8] Anon. 2020. An inline anonymous citation. Tech report.\n",
        );
        let stripped = strip_page_headers(text);
        assert!(!stripped.lines().any(|l| l.trim() == "Anon."), "{stripped}");
        assert!(stripped.contains("A study of"));
        assert!(stripped.contains("things. In Proc."));
        assert!(
            stripped.contains("Anon. 2020. An inline anonymous citation"),
            "inline Anon. citation must survive: {stripped}"
        );
    }

    #[test]
    fn test_strip_page_headers_acm_placeholder() {
        // ACM acmart template default running header (two lines: paper title + conference info)
        // appearing in the middle of a reference at a page break.
        // Real-world variant uses curly apostrophe (U+2019) from PDF text extraction.
        let text = concat!(
            "[23] Martin Kleppmann et al. 2024. Bluesky and the\n",
            "Blocking in the Bluesky with Diamonds\n",
            "Conference\u{2019}17, July 2017, Washington, DC, USA\n",
            "at protocol: Usable decentralized social media. In Workshop.\n",
        );
        let stripped = strip_page_headers(text);
        assert!(
            !stripped.contains("Conference\u{2019}17") && !stripped.contains("Conference'17"),
            "Should strip Conference'17 placeholder: {}",
            stripped
        );
        assert!(
            !stripped.contains("Blocking in the Bluesky with Diamonds"),
            "Should strip paper title running header above conference info: {}",
            stripped
        );
        assert!(stripped.contains("Bluesky and the"));
        assert!(stripped.contains("at protocol"));

        // ASCII apostrophe variant with day range
        let text2 = concat!(
            "before text\n",
            "Some Paper Title\n",
            "Conference '24, October 14-18, 2024, Salt Lake City, UT, USA\n",
            "after text\n",
        );
        let stripped2 = strip_page_headers(text2);
        assert!(!stripped2.contains("Conference '24"));
        assert!(!stripped2.contains("Some Paper Title"));
    }

    #[test]
    fn test_strip_page_headers_popets_odd_page() {
        // Odd page header: title line + journal-name line (two lines, as extracted from the PDF)
        // MuPDF extracts each printed text line separately, so the title and journal
        // are on adjacent lines:
        //   "QUICstep: Evaluating connection migration based QUIC censorship circumvention"
        //   "Proceedings on Privacy Enhancing Technologies 2026(1)"
        let header = "QUICstep: Evaluating connection migration based QUIC censorship circumvention\nProceedings on Privacy Enhancing Technologies 2026(1)";
        let text = format!("some text before\n{header}\nsome text after");
        let stripped = strip_page_headers(&text);
        assert!(
            !stripped.contains("QUICstep: Evaluating"),
            "Should strip PoPETs title fragment from odd-page header: {stripped}"
        );
        assert!(
            !stripped.contains("Proceedings on Privacy Enhancing Technologies 2026"),
            "Should strip PoPETs journal+year from odd-page header: {stripped}"
        );
        assert!(stripped.contains("some text before"));
        assert!(stripped.contains("some text after"));
    }

    #[test]
    fn test_strip_page_headers_popets_odd_page_same_line() {
        // Odd page header: title and journal name on the SAME line
        // (also valid — some PDF layouts produce this)
        let header = "QUICstep: Evaluating connection migration based QUIC censorship circumvention Proceedings on Privacy Enhancing Technologies 2026(1)";
        let text = format!("some text before\n{header}\nsome text after");
        let stripped = strip_page_headers(&text);
        assert!(
            !stripped.contains("QUICstep: Evaluating"),
            "Should strip same-line PoPETs header: {stripped}"
        );
        assert!(
            !stripped.contains("Proceedings on Privacy Enhancing Technologies 2026"),
            "Should strip journal+year from same-line PoPETs header: {stripped}"
        );
        assert!(stripped.contains("some text before"));
        assert!(stripped.contains("some text after"));
    }

    #[test]
    fn test_strip_page_headers_popets_even_page() {
        // Even page header: just "Proceedings on Privacy Enhancing Technologies <year>(<issue>)"
        // (no page number, no title — appears as a standalone fragment between references)
        let text = "...USENIX, 2020. Proceedings on Privacy Enhancing Technologies 2026(1) Next author et al.";
        let stripped = strip_page_headers(text);
        assert!(
            !stripped.contains("Proceedings on Privacy Enhancing Technologies 2026"),
            "Should strip PoPETs journal+year from even-page header: {stripped}"
        );
        assert!(stripped.contains("USENIX, 2020."));
        assert!(stripped.contains("Next author et al."));
    }

    #[test]
    fn test_strip_page_headers_popets_preserves_references() {
        // Citations to PoPETs papers use a comma after the journal name — must NOT be stripped.
        let text = concat!(
            "Barradas et al. DeltaShaper: Enabling unobservable TCP tunneling. ",
            "Proceedings on Privacy Enhancing Technologies, 2017(4):1–20.\n",
            "Fifield et al. Blocking-resistant communication through domain fronting. ",
            "Proceedings on Privacy Enhancing Technologies, 2015(2).\n",
        );
        let stripped = strip_page_headers(text);
        assert!(
            stripped.contains("DeltaShaper"),
            "Should preserve citations to PoPETs papers: {stripped}"
        );
        assert!(
            stripped.contains("Blocking-resistant communication"),
            "Should preserve citations to PoPETs papers: {stripped}"
        );
        assert!(
            stripped.contains("Proceedings on Privacy Enhancing Technologies, 2017"),
            "Journal name in citations must be preserved: {stripped}"
        );
    }

    #[test]
    fn test_segment_ieee_with_popets_page_header() {
        // Simulates a PoPETs paper where the running page header appears between references.
        // Odd-page format: "<paper_title> Proceedings on Privacy Enhancing Technologies <year>(<issue>)"
        // (no leading page number — confirmed by inspecting popets-2026-0014.pdf)
        let text = concat!(
            "[1] First reference with a long enough title here.\n",
            "[2] Second reference also with sufficient content.\n",
            "[3] Third reference ends before the page break.\n",
            "QUICstep: Evaluating connection migration based QUIC censorship circumvention ",
            "Proceedings on Privacy Enhancing Technologies 2026(1)\n",
            "[4] Fourth reference starts new page content here.\n",
            "[5] Fifth reference continues normally with text.\n",
            "[6] Sixth reference completes the section here.\n",
        );
        let refs = segment_references(text);
        assert_eq!(
            refs.len(),
            6,
            "Should find 6 IEEE refs after stripping PoPETs header: {:?}",
            refs
        );
        assert!(refs[0].contains("First reference"));
        assert!(refs[3].contains("Fourth reference"));
        assert!(
            !refs.iter().any(|r| r.contains("QUICstep")),
            "PoPETs page-number+title must not appear in any reference"
        );
        assert!(
            !refs
                .iter()
                .any(|r| r.contains("Proceedings on Privacy Enhancing Technologies 2026")),
            "PoPETs journal+year header must not appear in any reference"
        );
    }

    #[test]
    fn test_strip_page_headers_standalone_page_number() {
        // Confirmed via a real MuPDF extraction: a running page-number
        // footer lands on its own line, blank lines on both sides,
        // splitting a reference that wraps across a page break.
        let text = concat!(
            "[1] Jordan T. Whitfield and Priya N. Ramachandran. Toward a\n",
            "framework-informed qualitative research approach: Guidelines\n",
            "\n",
            "14\n",
            "\n",
            "\n",
            "for ensuring the safety and promoting the resilience of re-\n",
            "search participants. Qualitative Research in Sociology,\n",
            "18(2):211\u{2013}238, 2021. doi:10.1080/14780887.2021.\n",
            "1234567.\n",
            "\n",
            "[2] Marisol Fontaine. Mobilizing community outreach data.\n",
        );
        let stripped = strip_page_headers(text);
        assert!(
            !stripped.lines().any(|l| l.trim() == "14"),
            "Standalone page-number line must be stripped: {stripped}"
        );
    }

    #[test]
    fn test_strip_page_headers_preserves_page_ranges_and_years() {
        // A page range or year that's part of real citation text (not
        // isolated on its own line) must survive untouched.
        let text = "Qualitative Research in Psychology, 20(1):121\u{2013}154, 2023.";
        let stripped = strip_page_headers(text);
        assert_eq!(stripped, text, "Inline page range/year must be preserved");
    }

    #[test]
    fn test_segment_ieee_reference_split_by_standalone_page_number_rejoins() {
        // End-to-end regression for the exact production bug: without
        // stripping the standalone "14", the segmenter splits reference
        // [1] into two pieces at the page-number paragraph break, and the
        // back half ("ensuring the safety...") comes out as its own
        // orphaned segment with no author/title — an empty-title
        // "reference" that can never resolve against any database.
        //
        // Three `[N]` refs, not two: `try_ieee_with_config` requires at
        // least 3 bracket matches before it even attempts IEEE
        // segmentation (guards against misfiring on `[2017]`-style
        // author-year citations), so a 2-ref sample never exercises the
        // code path this test targets.
        let text = concat!(
            "[1] Jordan T. Whitfield and Priya N. Ramachandran. Toward a\n",
            "framework-informed qualitative research approach: Guidelines\n",
            "\n",
            "14\n",
            "\n",
            "\n",
            "for ensuring the safety and promoting the resilience of re-\n",
            "search participants. Qualitative Research in Sociology,\n",
            "18(2):211\u{2013}238, 2021. doi:10.1080/14780887.2021.\n",
            "1234567.\n",
            "\n",
            "[2] Marisol Fontaine, Devon Okafor, and\n",
            "Renata Bergstrom. Mobilizing community data: Reflections\n",
            "of a researcher mediating between data and organization.\n",
            "\n",
            "[3] Halima Osei, Nadia Reyes, Wentao Lin, and\n",
            "Caleb Fitzgerald. Moderation as empowerment: Creating\n",
            "and managing community-run digital safe spaces.\n",
        );
        let refs = segment_references(text);
        assert_eq!(refs.len(), 3, "Should find exactly 3 references: {refs:?}");
        assert!(
            refs[0].contains("Jordan T. Whitfield") && refs[0].contains("ensuring the safety"),
            "Reference [1] must stay whole across the page-number split: {:?}",
            refs[0]
        );
        assert!(
            !refs
                .iter()
                .any(|r| r.trim_start().starts_with("ensuring the safety")),
            "The page-break tail must not become its own orphaned segment: {refs:?}"
        );
    }

    #[test]
    fn test_find_references_uses_last_header() {
        // Some papers have multiple "References" headers (e.g., table headers like
        // "Table 2: References to related work") before the actual reference list.
        // We should use the LAST occurrence.
        let text = concat!(
            "Table 2: Classification\n\nReferences\n\n",
            "Type Variants Post Quantum...\n\n",
            "5 Conclusion\n\nReferences\n\n",
            "[1] First real reference here.\n",
            "[2] Second real reference here.\n",
        );
        let section = find_references_section(text).unwrap();
        // Should contain the actual references, not the table content
        assert!(
            section.contains("[1] First real reference"),
            "Section: {}",
            section
        );
        assert!(
            !section.contains("Classification"),
            "Should not contain table content"
        );
    }

    // ─── looks_like_reference: structural validity ──────────────────

    #[test]
    fn looks_like_reference_drops_punctuation_prefixed_fragment() {
        // baweja ref 58 in the USENIX 2026 corpus: a column-break
        // artifact that opens with a comma. Real refs never do.
        let body = ", and as a result they suffer from a logN overhead on the prover time.";
        assert!(!looks_like_reference(body));
    }

    #[test]
    fn looks_like_reference_drops_period_prefixed_fragment() {
        // gong ref 66: starts with ". Theorem 4. Let p0 = N(0,C2σ2)..."
        let body = ". Theorem 4. Let p0 = N(0,C2σ2) and p1 = N(1,C2σ2) denote the probability density functions.";
        assert!(!looks_like_reference(body));
    }

    #[test]
    fn looks_like_reference_drops_long_body_text() {
        // fan ref 63: "Datasets. The experiments are performed on five
        // commonly-used scalable realistic graph datasets..." Long, no
        // year, no DOI, no URL, no venue cue → body text.
        let body = "Datasets. The experiments are performed on five commonly-used scalable realistic graph datasets: Cora, Cora_ML, Cite-seer, Amazon Photo, and PubMed. Baselines. To evaluate our approach, we employ four types of graph adversarial attacks.";
        assert!(!looks_like_reference(body));
    }

    #[test]
    fn looks_like_reference_drops_algorithm_pseudocode() {
        // chen-liqun ref 110: KP-ABS algorithm pseudocode from an appendix.
        let body = "KP-ABS with Type-III pairings (mpk, msk) ←Setup(1λ). Run GroupGen(1λ) to obtain the group parameters par. Pick α and a hash function H.";
        assert!(!looks_like_reference(body));
    }

    #[test]
    fn looks_like_reference_keeps_ref_with_4digit_year() {
        let r = "Allan Wigfield and Jacquelynne S. Eccles. Expectancy-Value Theory of Achievement Motivation. Contemporary Educational Psychology, 25(1):68-81, 2000.";
        assert!(looks_like_reference(r));
    }

    #[test]
    fn looks_like_reference_keeps_ref_with_apostrophe_year() {
        // baweja's heavy '24-style citations: long but no 4-digit year.
        let r = "A. Arun, S. T. V. Setty, and J. Thaler. \"Jolt: SNARKs for Virtual Machines via Lookups\". In: EUROCRYPT '24. Lecture Notes in Computer Science.";
        assert!(looks_like_reference(r));
    }

    #[test]
    fn looks_like_reference_keeps_ref_with_doi() {
        let r = "S. Smith. A title. Some Journal, 10.1145/1234567.1234568. Pages 1-10. With more text padding to push past one hundred characters total.";
        assert!(looks_like_reference(r));
    }

    #[test]
    fn looks_like_reference_keeps_ref_with_url() {
        let r = "bomctl/bomctl. https://github.com/bomctl/bomctl. original-date: 2024-01-10T18:42:31Z. Lower-case GitHub repo references are legitimate.";
        assert!(looks_like_reference(r));
    }

    #[test]
    fn looks_like_reference_keeps_short_ref_without_markers() {
        // Short refs like "RFC 5246" or "ISO 9001" don't always carry
        // any of the academic-marker patterns, but they're real refs.
        // The 100-char floor preserves them.
        assert!(looks_like_reference("RFC 5246"));
        assert!(looks_like_reference("ISO 9001"));
        assert!(looks_like_reference(
            "Dmitry Kogan and Henry Corrigan-Gibbs. Private Blocklist Lookups with Checklist."
        ));
    }

    #[test]
    fn looks_like_reference_drops_empty() {
        assert!(!looks_like_reference(""));
        assert!(!looks_like_reference("   \n  "));
    }
}
