//! Weighted prefix, substring, and fuzzy subsequence search across [`DesktopEntry`] lists.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

use super::parse::first_exec_token;
use super::scan::LauncherFilterContext;
use super::{DesktopEntry, DesktopSearchMatch};

pub fn search_desktop_entries<'a>(
    entries: &'a [DesktopEntry],
    query: &str,
) -> Vec<DesktopSearchMatch<'a>> {
    search_desktop_entries_with_weights(entries, query, None)
}

/// Searches `entries` for `query` with optional per-`DesktopEntry::id` launch frequency weights
/// (`launch_counts`) to boost frequently used applications.
#[must_use]
pub fn search_desktop_entries_with_weights<'a>(
    entries: &'a [DesktopEntry],
    query: &str,
    launch_counts: Option<&HashMap<String, u32>>,
) -> Vec<DesktopSearchMatch<'a>> {
    if entries.is_empty() {
        return Vec::new();
    }
    let mut ctx = LauncherFilterContext::from_env();
    search_entries_with_ctx(entries, query, launch_counts, &mut ctx)
}

pub(super) fn search_entries_with_ctx<'a>(
    entries: &'a [DesktopEntry],
    query: &str,
    launch_counts: Option<&HashMap<String, u32>>,
    ctx: &mut LauncherFilterContext,
) -> Vec<DesktopSearchMatch<'a>> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();

    let mut matches: Vec<(DesktopSearchMatch<'a>, String)> = Vec::new();
    for entry in entries {
        if !ctx.is_visible(entry) {
            continue;
        }
        let freq_bonus = launch_counts
            .and_then(|map| map.get(&entry.id))
            .copied()
            .unwrap_or(0)
            .min(100_000)
            .saturating_mul(20);
        let name_lower = entry.name.to_lowercase();

        if terms.is_empty() {
            matches.push((
                DesktopSearchMatch {
                    entry,
                    score: freq_bonus,
                },
                name_lower,
            ));
            continue;
        }

        if let Some(match_score) = score_entry_terms(entry, &name_lower, &terms) {
            matches.push((
                DesktopSearchMatch {
                    entry,
                    score: match_score.saturating_add(freq_bonus),
                },
                name_lower,
            ));
        }
    }

    matches.sort_by(|(a, a_name), (b, b_name)| {
        b.score
            .cmp(&a.score)
            .then_with(|| a_name.cmp(b_name))
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });
    matches.into_iter().map(|(m, _)| m).collect()
}

#[inline]
fn find_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        if n.is_empty() {
            return Some(0);
        }
        if n.len() > h.len() {
            return None;
        }
        h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
    } else {
        haystack.to_lowercase().find(needle_lower)
    }
}

#[inline]
fn starts_with_ci(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        h.len() >= n.len() && h[..n.len()].eq_ignore_ascii_case(n)
    } else {
        haystack.to_lowercase().starts_with(needle_lower)
    }
}

fn score_entry_terms(entry: &DesktopEntry, name_lower: &str, terms: &[String]) -> Option<u32> {
    let mut exec_bin_cache: Option<Option<Cow<'_, str>>> = None;

    let mut total = 0u32;
    for term in terms {
        let t = term.as_str();
        let mut best = score_name(name_lower, t).unwrap_or(0);

        if best < 260
            && let Some(ref g) = entry.generic_name
            && let Some(idx) = find_ci(g, t)
        {
            best = best.max(if idx == 0 { 280 } else { 250 });
        }
        if best < 240 {
            for kw in &entry.keywords {
                if starts_with_ci(kw, t) {
                    best = best.max(240);
                    break;
                } else if find_ci(kw, t).is_some() {
                    best = best.max(210);
                }
            }
        }
        if best < 200 {
            let exec_bin = exec_bin_cache.get_or_insert_with(|| {
                let tok = first_exec_token(entry.exec.as_deref()?)?;
                match tok {
                    Cow::Borrowed(s) => Path::new(s)
                        .file_name()
                        .and_then(|f| f.to_str())
                        .map(Cow::Borrowed),
                    Cow::Owned(s) => Path::new(&s)
                        .file_name()
                        .and_then(|f| f.to_str())
                        .map(|f| Cow::Owned(f.to_owned())),
                }
            });
            let exec_ref = exec_bin.as_deref();
            if exec_ref.is_some_and(|e| starts_with_ci(e, t)) {
                best = best.max(200);
            } else if exec_ref.is_some_and(|e| find_ci(e, t).is_some())
                || find_ci(&entry.id, t).is_some()
            {
                best = best.max(175);
            }
        }
        if best < 140 && entry.categories.iter().any(|c| find_ci(c, t).is_some()) {
            best = best.max(140);
        }
        if best < 110
            && entry
                .comment
                .as_deref()
                .is_some_and(|c| find_ci(c, t).is_some())
        {
            best = best.max(110);
        }

        if best == 0 {
            return None;
        }
        total = total.saturating_add(best);
    }
    Some(total)
}

fn score_name(name_lower: &str, term: &str) -> Option<u32> {
    if name_lower == term {
        return Some(1000);
    }
    if name_lower.starts_with(term) {
        let penalty = (name_lower.len().saturating_sub(term.len())).min(150) as u32;
        return Some(850 - penalty);
    }
    if let Some(pos) = name_lower.find(term) {
        let at_word_start = name_lower[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| matches!(c, ' ' | '-' | '_' | '/' | '.'));
        return Some(if at_word_start { 700 } else { 550 });
    }
    fuzzy_subsequence_score(name_lower, term)
}

fn fuzzy_subsequence_score(haystack: &str, needle: &str) -> Option<u32> {
    let mut n_chars = needle.chars();
    let mut target = n_chars.next()?;
    let mut prev_match_char_idx: Option<usize> = None;
    let mut first_match_char_idx = None;
    let mut consecutive = 0u32;
    let mut word_starts = 0u32;
    let mut prev_ch = ' ';

    for (char_idx, ch) in haystack.chars().enumerate() {
        if ch == target {
            if first_match_char_idx.is_none() {
                first_match_char_idx = Some(char_idx);
            }
            if prev_match_char_idx == Some(char_idx.wrapping_sub(1)) && char_idx > 0 {
                consecutive = consecutive.saturating_add(1);
            }
            if char_idx == 0 || matches!(prev_ch, ' ' | '-' | '_' | '/' | '.') {
                word_starts = word_starts.saturating_add(1);
            }
            prev_match_char_idx = Some(char_idx);
            if let Some(next) = n_chars.next() {
                target = next;
            } else {
                let span = char_idx.saturating_sub(first_match_char_idx.unwrap_or(0)) as u32;
                let score = 340u32
                    .saturating_add(consecutive.saturating_mul(20))
                    .saturating_add(word_starts.saturating_mul(15))
                    .saturating_sub(span.saturating_mul(4));
                return Some(score.clamp(280, 480));
            }
        }
        prev_ch = ch;
    }
    None
}
