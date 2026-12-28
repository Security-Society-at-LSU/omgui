use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

struct TraceLine {
    plain: String,
    styled: String,
    prefix: String,
    has_sgr: bool,
    ends_active: bool,
}

pub fn styled(result: &Value, visible: &str) -> Option<String> {
    if visible.is_empty() {
        return None;
    }
    let history = result.pointer("/details/trace/history")?.as_array()?;
    let mut has_esc = false;
    let mut total_len = 0usize;
    for event in history {
        if let Some(text) = output_text(event) {
            has_esc |= text.as_bytes().contains(&0x1b);
            total_len += text.len();
        }
    }
    if !has_esc {
        return None;
    }
    let mut raw = String::with_capacity(total_len);
    for event in history {
        if let Some(text) = output_text(event) {
            raw.push_str(text);
        }
    }
    let trace_lines = parse_trace(&raw);
    let mut positions: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, line) in trace_lines.iter().enumerate() {
        positions.entry(line.plain.as_str()).or_default().push(idx);
    }
    let mut heads: HashMap<&str, usize> = HashMap::new();
    let mut next_trace = 0usize;
    let mut out = String::with_capacity(visible.len());
    let mut styled_any = false;

    for segment in visible.split_inclusive('\n') {
        let (body, eol) = if let Some(rest) = segment.strip_suffix("\r\n") {
            (rest, "\r\n")
        } else if let Some(rest) = segment.strip_suffix('\n') {
            (rest, "\n")
        } else {
            (segment, "")
        };
        let mut matched_styled = false;
        if !body.trim().is_empty()
            && let Some(indices) = positions.get(body)
        {
            let head = heads.entry(body).or_insert(0);
            while *head < indices.len() && indices[*head] < next_trace {
                *head += 1;
            }
            if let Some(&pos) = indices.get(*head) {
                *head += 1;
                next_trace = pos + 1;
                let line = &trace_lines[pos];
                if !line.prefix.is_empty() || line.has_sgr {
                    out.push_str(&line.prefix);
                    out.push_str(&line.styled);
                    if line.ends_active {
                        out.push_str("\x1b[0m");
                    }
                    styled_any = true;
                    matched_styled = true;
                }
            }
        }
        if !matched_styled {
            out.push_str(body);
        }
        out.push_str(eol);
    }

    styled_any.then_some(out)
}

fn output_text(event: &Value) -> Option<&str> {
    if event["kind"].as_str() == Some("Output") && matches!(event["fd"].as_u64(), Some(1 | 2)) {
        event["text"].as_str()
    } else {
        None
    }
}

fn parse_trace(raw: &str) -> Vec<TraceLine> {
    let bytes = raw.as_bytes();
    let mut lines = Vec::new();
    let mut plain = String::new();
    let mut styled = String::new();
    let mut active = Style::default();
    let mut prefix = String::new();
    let mut has_sgr = false;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'\n' => {
                lines.push(TraceLine {
                    plain: std::mem::take(&mut plain),
                    styled: std::mem::take(&mut styled),
                    prefix: std::mem::replace(&mut prefix, active.prefix()),
                    has_sgr: std::mem::take(&mut has_sgr),
                    ends_active: !active.0.is_empty(),
                });
                i += 1;
            }
            b'\r' => {
                if bytes.get(i + 1) == Some(&b'\n') {
                    lines.push(TraceLine {
                        plain: std::mem::take(&mut plain),
                        styled: std::mem::take(&mut styled),
                        prefix: std::mem::replace(&mut prefix, active.prefix()),
                        has_sgr: std::mem::take(&mut has_sgr),
                        ends_active: !active.0.is_empty(),
                    });
                    i += 2;
                } else {
                    i += 1;
                }
            }
            b'\x1b' => {
                match bytes.get(i + 1).copied() {
                    Some(b'[') => {
                        let params_start = i + 2;
                        let mut j = params_start;
                        while let Some(&p) = bytes.get(j) {
                            if (0x30..=0x3f).contains(&p) {
                                j += 1;
                            } else {
                                break;
                            }
                        }
                        let params_end = j;
                        while let Some(&m) = bytes.get(j) {
                            if (0x20..=0x2f).contains(&m) {
                                j += 1;
                            } else {
                                break;
                            }
                        }
                        if let Some(&final_byte) = bytes.get(j)
                            && (0x40..=0x7e).contains(&final_byte)
                        {
                            if final_byte == b'm' && j == params_end {
                                let params = &raw[params_start..params_end];
                                if params.len() <= 128 && params.bytes().all(|c| c.is_ascii_digit() || c == b';') {
                                    has_sgr |= active.apply(params);
                                    styled.push_str("\x1b[");
                                    styled.push_str(params);
                                    styled.push('m');
                                }
                            }
                            i = j + 1;
                        } else {
                            i = j;
                        }
                    }
                    Some(b']') => i = string_end(bytes, i + 2, true),
                    Some(b'P' | b'X' | b'^' | b'_') => i = string_end(bytes, i + 2, false),
                    Some(_) => {
                        let mut j = i + 1;
                        while let Some(&m) = bytes.get(j) {
                            if (0x20..=0x2f).contains(&m) {
                                j += 1;
                            } else {
                                break;
                            }
                        }
                        if bytes.get(j).is_some_and(|&f| (0x30..=0x7e).contains(&f)) {
                            i = j + 1;
                        } else {
                            i = j;
                        }
                    }
                    None => i += 1,
                }
            }
            b'\t' => {
                plain.push('\t');
                styled.push('\t');
                i += 1;
            }
            0x00..=0x08 | 0x0b..=0x0c | 0x0e..=0x1a | 0x1c..=0x1f | 0x7f => {
                i += 1;
            }
            0x20..=0x7e => {
                let start = i;
                i += 1;
                while let Some(&next) = bytes.get(i) {
                    if (0x20..=0x7e).contains(&next) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let chunk = &raw[start..i];
                plain.push_str(chunk);
                styled.push_str(chunk);
            }
            0xc2 if bytes.get(i + 1).is_some_and(|&c| (0x80..=0x9f).contains(&c)) => {
                let c1 = bytes[i + 1];
                i += 2;
                match c1 {
                    0x9d => i = string_end(bytes, i, true),
                    0x90 | 0x98 | 0x9e | 0x9f => i = string_end(bytes, i, false),
                    0x9b => {
                        while let Some(&p) = bytes.get(i) {
                            if (0x30..=0x3f).contains(&p) {
                                i += 1;
                            } else {
                                break;
                            }
                        }
                        while let Some(&m) = bytes.get(i) {
                            if (0x20..=0x2f).contains(&m) {
                                i += 1;
                            } else {
                                break;
                            }
                        }
                        if bytes.get(i).is_some_and(|&f| (0x40..=0x7e).contains(&f)) {
                            i += 1;
                        }
                    }
                    _ => {}
                }
            }
            _ => {
                let ch = raw[i..].chars().next().unwrap();
                plain.push(ch);
                styled.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    if !plain.is_empty() || !styled.is_empty() {
        lines.push(TraceLine {
            plain,
            styled,
            prefix,
            has_sgr,
            ends_active: !active.0.is_empty(),
        });
    }

    lines
}

fn string_end(bytes: &[u8], mut i: usize, osc: bool) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            0x07 if osc => return i + 1,
            0x18 | 0x1a => return i + 1,
            0x1b => return if bytes.get(i + 1) == Some(&b'\\') { i + 2 } else { i },
            0xc2 if bytes.get(i + 1) == Some(&0x9c) => return i + 2,
            _ => i += 1,
        }
    }
    bytes.len()
}

#[derive(Default)]
struct Style(BTreeMap<u8, String>);

impl Style {
    fn prefix(&self) -> String {
        if self.0.is_empty() { return String::new(); }
        format!("\x1b[{}m", self.0.values().map(String::as_str).collect::<Vec<_>>().join(";"))
    }

    fn apply(&mut self, params: &str) -> bool {
        let codes: Vec<u16> = params.split(';').map(|code| code.parse().unwrap_or(0)).collect();
        let mut i = 0;
        while i < codes.len() {
            let code = codes[i];
            let len = match (code, codes.get(i + 1)) {
                (38 | 48 | 58, Some(5)) => 3,
                (38 | 48 | 58, Some(2)) => 5,
                (38 | 48 | 58, _) => return !self.0.is_empty(),
                _ => 1,
            };
            let Some(sequence) = codes.get(i..i + len) else { return !self.0.is_empty() };
            i += len;
            let slot = match code {
                0 => { self.0.clear(); continue; }
                22 => { self.0.remove(&1); self.0.remove(&2); continue; }
                23..=25 | 27..=29 => { self.0.remove(&(code as u8 - 20)); continue; }
                39 | 49 | 59 => { self.0.remove(&(code as u8 - 1)); continue; }
                55 => { self.0.remove(&53); continue; }
                1..=5 | 7..=9 | 53 => code as u8,
                30..=38 | 90..=97 => 38,
                40..=48 | 100..=107 => 48,
                58 => 58,
                _ => continue,
            };
            self.0.insert(slot, sequence.iter().map(u16::to_string).collect::<Vec<_>>().join(";"));
        }
        !self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn trace(events: Vec<Value>) -> Value {
        json!({ "details": { "trace": { "history": events } } })
    }

    fn out(fd: u64, text: &str) -> Value {
        json!({ "kind": "Output", "fd": fd, "text": text })
    }

    fn strip_sgr(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut res = String::with_capacity(s.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'[') {
                let mut j = i + 2;
                while bytes.get(j).is_some_and(|b| b.is_ascii_digit() || *b == b';') {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'm') {
                    i = j + 1;
                    continue;
                }
            }
            let ch = s[i..].chars().next().unwrap();
            res.push(ch);
            i += ch.len_utf8();
        }
        res
    }

    fn check_invariant(result: &Value, visible: &str) -> String {
        let got = styled(result, visible).expect("expected styled output");
        assert_eq!(strip_sgr(&got), visible);
        got
    }

    #[test]
    fn a_captured_omp_result_regains_its_colors() {
        let result = trace(vec![
            json!({"seq": 5, "segment": 0, "kind": "Output", "fd": 1, "text": "\x1b[31mRED\x1b[0m / \x1b[32mGREEN\x1b[0m\n"}),
            json!({"seq": 7, "kind": "RunEnd", "status": 0}),
            json!({"seq": 12, "segment": 1, "kind": "Output", "fd": 1, "text": "\x1b[31mout\x1b[39m\n"}),
            out(2, "\x1b[1;32merr\x1b[0m\n"),
        ]);
        let got = check_invariant(&result, "RED / GREEN\nout\nerr\n\n\n[ended by exit/errexit]\n\n[exit code 9]");
        assert_eq!(got, "\x1b[31mRED\x1b[0m / \x1b[32mGREEN\x1b[0m\n\x1b[31mout\x1b[39m\n\x1b[1;32merr\x1b[0m\n\n\n[ended by exit/errexit]\n\n[exit code 9]");
    }

    #[test]
    fn split_escape_across_output_events() {
        let result = trace(vec![
            out(1, "\x1b[3"),
            out(1, "1mRED\x1b"),
            out(1, "[0m\n"),
        ]);
        let visible = "RED\n";
        let got = check_invariant(&result, visible);
        assert_eq!(got, "\x1b[31mRED\x1b[0m\n");
    }

    #[test]
    fn multiline_color_carries_active_sgr_and_resets_each_line() {
        let result = trace(vec![out(1, "\x1b[31mfirst\nsecond\n\x1b[0mplain\n")]);
        let visible = "first\nsecond\nplain\n";
        let got = check_invariant(&result, visible);
        assert_eq!(got, "\x1b[31mfirst\x1b[0m\n\x1b[31msecond\x1b[0m\n\x1b[31m\x1b[0mplain\n");
    }

    #[test]
    fn first_parameter_zero_and_empty_sgr_reset_active() {
        let result = trace(vec![out(1, "\x1b[31ma\n\x1b[mb\n\x1b[34mc\n\x1b[0;32md\ne\n\x1b[0mf\n")]);
        let visible = "a\nb\nc\nd\ne\nf\n";
        let got = check_invariant(&result, visible);
        assert_eq!(
            got,
            "\x1b[31ma\x1b[0m\n\x1b[31m\x1b[mb\n\x1b[34mc\x1b[0m\n\x1b[34m\x1b[0;32md\x1b[0m\n\x1b[32me\x1b[0m\n\x1b[32m\x1b[0mf\n"
        );
    }

    #[test]
    fn bold_256_and_rgb_sgr_retained() {
        let raw = "\x1b[1;38;5;208morange\x1b[0m\n\x1b[38;2;10;20;30;48;2;40;50;60mrgb\x1b[0m";
        let result = trace(vec![out(1, raw)]);
        let visible = "orange\nrgb";
        let got = check_invariant(&result, visible);
        assert_eq!(got, raw);
    }

    #[test]
    fn osc_string_payload_cursor_and_controls_stripped_keeping_tab() {
        let raw = "\x1b]0;window title\x07\x1b[2J\x1b[1;1H\x1bPignored\x1b\\\x1b[32ma\tb\x08\x07\x1b[0m\x1b[?25h\n\x1b]8;;https://example.test\x1b\\link\x1b]8;;\x1b\\\x1b[33m!\x1b[0m";
        let result = trace(vec![out(1, raw)]);
        let visible = "a\tb\nlink!";
        let got = check_invariant(&result, visible);
        assert_eq!(got, "\x1b[32ma\tb\x1b[0m\nlink\x1b[33m!\x1b[0m");
    }

    #[test]
    fn non_sgr_colon_and_intermediate_csi_stripped() {
        let raw = "\x1b[31:2mcolon\x1b[>4;2mgt\x1b[31 mspace\x1b[32mok\x1b[0m";
        let result = trace(vec![out(1, raw)]);
        let visible = "colongtspaceok";
        let got = check_invariant(&result, visible);
        assert_eq!(got, "colongtspace\x1b[32mok\x1b[0m");
    }

    #[test]
    fn crlf_normalized_for_matching_and_visible_endings_preserved() {
        let result = trace(vec![out(1, "\x1b[31mone\r\n\x1b[32mtwo\r\n")]);
        assert_eq!(
            check_invariant(&result, "one\r\ntwo\r\n"),
            "\x1b[31mone\x1b[0m\r\n\x1b[31m\x1b[32mtwo\x1b[0m\r\n"
        );
        assert_eq!(
            check_invariant(&result, "one\ntwo\n"),
            "\x1b[31mone\x1b[0m\n\x1b[31m\x1b[32mtwo\x1b[0m\n"
        );
        assert_eq!(
            check_invariant(&result, "one\r\ntwo"),
            "\x1b[31mone\x1b[0m\r\n\x1b[31m\x1b[32mtwo\x1b[0m"
        );
    }

    #[test]
    fn repeated_identical_lines_keep_distinct_colors() {
        let result = trace(vec![out(
            1,
            "\x1b[31msame\x1b[0m\nsame\n\x1b[32msame\x1b[0m\n\x1b[34msame\x1b[0m\n",
        )]);
        let visible = "same\nsame\nsame\nsame\n";
        let got = check_invariant(&result, visible);
        assert_eq!(
            got,
            "\x1b[31msame\x1b[0m\nsame\n\x1b[32msame\x1b[0m\n\x1b[34msame\x1b[0m\n"
        );
    }

    #[test]
    fn notice_and_removed_middle_match_surrounding_lines() {
        let result = trace(vec![out(
            1,
            "\x1b[31mhead\x1b[0m\n\x1b[33mmid1\x1b[0m\n\x1b[33mmid2\x1b[0m\n\x1b[32mtail\x1b[0m\n",
        )]);
        let visible = "head\n[... 2 lines truncated ...]\ntail\n";
        let got = check_invariant(&result, visible);
        assert_eq!(
            got,
            "\x1b[31mhead\x1b[0m\n[... 2 lines truncated ...]\n\x1b[32mtail\x1b[0m\n"
        );
    }

    #[test]
    fn missing_colorless_or_reset_only_trace_returns_none() {
        assert_eq!(styled(&json!({}), "hello"), None);
        assert_eq!(styled(&trace(vec![]), "hello"), None);
        assert_eq!(styled(&trace(vec![out(1, "plain\n")]), "plain\n"), None);
        assert_eq!(styled(&trace(vec![out(1, "\x1b[0mplain\n")]), "plain\n"), None);
        assert_eq!(styled(&trace(vec![out(1, "\x1b[mplain\n")]), "plain\n"), None);
        assert_eq!(styled(&trace(vec![out(3, "\x1b[31mignored\x1b[0m")]), "ignored"), None);
        assert_eq!(styled(&trace(vec![json!({ "kind": "Input", "fd": 0, "text": "\x1b[31mignored\x1b[0m" })]), "ignored"), None);
        assert_eq!(styled(&trace(vec![out(1, "\x1b[31mRED\x1b[0m")]), ""), None);
        assert_eq!(styled(&trace(vec![out(1, "\x1b[31mRED\x1b[0m")]), "   \n\n"), None);
        assert_eq!(styled(&trace(vec![out(1, "\x1b[31mOTHER\x1b[0m")]), "RED"), None);
    }

    #[test]
    fn c1_string_and_csi_sequences_stripped() {
        let raw = "\u{9d}0;title\u{9c}\u{9b}2J\u{90}dcs\u{9c}\x1b[36mcyan\x1b[0m\u{85}";
        let result = trace(vec![out(1, raw)]);
        let visible = "cyan";
        let got = check_invariant(&result, visible);
        assert_eq!(got, "\x1b[36mcyan\x1b[0m");
    }

    #[test]
    fn colors_closed_without_a_full_reset_do_not_pile_up() {
        let raw = "\x1b[1m\x1b[31merror\x1b[39m\x1b[22m done\n".repeat(2_000);
        let visible = "error done\n".repeat(2_000);
        let got = check_invariant(&trace(vec![out(1, &raw)]), &visible);
        assert_eq!(got, raw);
    }

    #[test]
    fn a_partial_reset_keeps_the_other_styles_on_the_next_line() {
        let result = trace(vec![out(1, "\x1b[1;31;44mone\x1b[39m\ntwo\x1b[0m\n")]);
        assert_eq!(check_invariant(&result, "one\ntwo\n"), "\x1b[1;31;44mone\x1b[39m\x1b[0m\n\x1b[1;44mtwo\x1b[0m\n");
    }
}
