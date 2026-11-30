//! Where the press that fired a hotkey goes among the raw input drained
//! with it (#142).
//!
//! Windows hands the thread a `WM_HOTKEY` before the raw input queued
//! ahead of it, and never shows the hotkey key's own press in raw input.
//! Each drained message keeps its time (the tick count when its input
//! happened), and so does the `WM_HOTKEY`: what came in an earlier tick
//! goes before the press, and what came in a later one after it. Within
//! the hotkey's own tick (10 to 16 ms) the order is not known, and the
//! press goes as late as it can have gone down: before its key came up, or
//! before one of its modifiers was let go on both sides after they last
//! came down together, whichever is first. So nothing typed before the stop is lost; a key
//! pressed in the same tick while the whole hotkey was held goes in before
//! it.

use std::ops::Range;

use auto_clicker_core::hotkeys::Binding;

/// Where the press goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spot {
    /// Before the event at this index.
    Insert(usize),
    /// In place of the event at this index: a raw press of the hotkey's
    /// key, which Windows never shows for the press itself, so it is the
    /// key repeating while the thread was busy.
    Replace(usize),
}

/// Where the press that fired `binding` at message time `fired_at` goes
/// among `keys` (each a key press, `true`, or release, of a code; `None`
/// for anything else), heard at `times`.
pub(super) fn spot(
    keys: &[Option<(u16, bool)>],
    times: &[u32],
    fired_at: u32,
    binding: Binding,
) -> Spot {
    let order = |time: u32| time.wrapping_sub(fired_at).cast_signed().signum();
    let from = times
        .iter()
        .position(|&time| order(time) >= 0)
        .unwrap_or(keys.len());
    let until = (from..keys.len())
        .find(|&at| times.get(at).is_some_and(|&time| order(time) > 0))
        .unwrap_or(keys.len());
    latest(&keys[..until], from, binding)
}

/// The latest the press can have gone down among `keys`, at `from` or
/// after: before its key came up, or before the event that left one of its
/// modifiers with neither side down, whichever is first.
fn latest(keys: &[Option<(u16, bool)>], from: usize, binding: Binding) -> Spot {
    let key = binding.key().code();
    let spans = chord_spans(keys, binding);
    // Its key's first release with its modifiers down together before it.
    let release = (from..keys.len())
        .find(|&at| keys[at] == Some((key, false)) && spans.iter().any(|span| span.start <= at));
    let end = release.unwrap_or(keys.len());
    let Some(span) = spans.iter().rev().find(|span| span.start <= end) else {
        return Spot::Insert(keys.len());
    };
    let start = span.start.max(from);
    let at = end.min(span.end.max(start));
    match (start..at).find(|&repeat| keys[repeat] == Some((key, true))) {
        Some(repeat) => Spot::Replace(repeat),
        None => Spot::Insert(at),
    }
}

/// The spans of `keys` during which every modifier of `binding` was down
/// together: from the place it came to be so (before the event there) to
/// the event that left a modifier with neither side down (or the end). A
/// modifier none of whose keys moves was down throughout, as it was when
/// the hotkey fired; a key whose first move is a release was down at the
/// start. One pass.
fn chord_spans(keys: &[Option<(u16, bool)>], binding: Binding) -> Vec<Range<usize>> {
    let first = first_moves(keys);
    let modifiers: Vec<[u16; 2]> = binding
        .modifiers()
        .iter()
        .map(|m| m.codes())
        .filter(|codes| {
            codes
                .iter()
                .any(|code| first.iter().any(|&(seen, _)| seen == *code))
        })
        .collect();
    let is_modifier = |code: u16| modifiers.iter().flatten().any(|&m| m == code);
    let mut down: Vec<u16> = first
        .iter()
        .filter(|&&(code, pressed)| !pressed && is_modifier(code))
        .map(|&(code, _)| code)
        .collect();
    let all_down = |down: &[u16]| {
        modifiers
            .iter()
            .all(|codes| codes.iter().any(|code| down.contains(code)))
    };
    let mut spans = Vec::new();
    let mut from = all_down(&down).then_some(0);
    for (at, moved) in keys.iter().enumerate() {
        if let Some(moved) = moved.filter(|&(code, _)| is_modifier(code)) {
            after_move(&mut down, moved);
        }
        match (from, all_down(&down)) {
            (Some(start), false) => {
                spans.push(start..at);
                from = None;
            }
            (None, true) => from = Some(at.saturating_add(1)),
            _ => {}
        }
    }
    spans.extend(from.map(|start| start..keys.len()));
    spans
}

/// Each key's first move in `keys`, in order.
fn first_moves(keys: &[Option<(u16, bool)>]) -> Vec<(u16, bool)> {
    let mut first: Vec<(u16, bool)> = Vec::new();
    for &(code, pressed) in keys.iter().flatten() {
        if !first.iter().any(|&(seen, _)| seen == code) {
            first.push((code, pressed));
        }
    }
    first
}

/// `down` after a key's press (`true`) or release.
fn after_move(down: &mut Vec<u16>, (code, pressed): (u16, bool)) {
    down.retain(|&held| held != code);
    if pressed {
        down.push(code);
    }
}

#[cfg(test)]
mod tests;
