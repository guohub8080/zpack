//! 零依赖轻量正则引擎（供批量重命名 `--regex` 使用）：
//! 支持 `^` `$` `.` `*` `+` `?` `{m,n}`（含非贪婪 `*?` `+?` `??`）、字符类 `[a-z]` `[^0-9]`、
//! 快捷类 `\d \D \w \W \s \S`、分组捕获 `(...)`、分支 `|`、以及替换模板中的 `$0` `$1`..`$9` `${1}` `$$`。
//! 内置步数上限防回溯爆炸（ReDoS 防护）。

/// 单次匹配最大回溯步数上限（防恶意病态正则卡死）
const MAX_MATCH_STEPS: usize = 200_000;

/// 单个捕获组的字符起止区间
type CaptureSpan = Option<(usize, usize)>;

/// 一次匹配中的全部分组捕获表（索引 0 为整段匹配）
type Captures = Vec<CaptureSpan>;

/// 单条求值分支结果：（匹配结束字符下标，捕获表）
type EvalBranch = (usize, Captures);

/// 编译后的正则模式
#[derive(Debug, Clone)]
pub struct LiteRegex {
    root: Node,
    group_count: usize,
    ignore_case: bool,
}

#[derive(Debug, Clone)]
enum Node {
    Empty,
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Group { index: usize, inner: Box<Node> },
    Repeat {
        inner: Box<Node>,
        min: usize,
        max: Option<usize>,
        lazy: bool,
    },
    AnchorStart,
    AnchorEnd,
    Atom(Atom),
}

#[derive(Debug, Clone)]
enum Atom {
    Any,
    Literal(char),
    Digit(bool),
    Word(bool),
    Space(bool),
    Class { negated: bool, items: Vec<ClassItem> },
}

#[derive(Debug, Clone)]
enum ClassItem {
    Single(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

impl LiteRegex {
    pub fn compile(pattern: &str, ignore_case: bool) -> Result<Self, String> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut parser = Parser {
            chars: &chars,
            pos: 0,
            group_count: 0,
        };
        let root = parser.parse_alt()?;
        if parser.pos < chars.len() {
            return Err(format!("正则存在未匹配的右括号，位置 {}", parser.pos + 1));
        }
        Ok(Self {
            root,
            group_count: parser.group_count,
            ignore_case,
        })
    }

    /// 替换全部非重叠匹配，支持 `$0` / `$1`..`$9` / `${1}` / `$$` 反向引用
    pub fn replace_all(&self, text: &str, replacement: &str) -> Result<String, String> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut search_pos = 0usize;
        let mut steps = 0usize;

        while search_pos <= chars.len() {
            let mut found: Option<(usize, usize, Captures)> = None;
            for start in search_pos..=chars.len() {
                let mut captures = vec![None; self.group_count + 1];
                if let Some(end) = self.match_from(&chars, start, &mut captures, &mut steps)? {
                    captures[0] = Some((start, end));
                    found = Some((start, end, captures));
                    break;
                }
            }
            let Some((start, end, captures)) = found else {
                for ch in &chars[search_pos..] {
                    out.push(*ch);
                }
                break;
            };
            for ch in &chars[search_pos..start] {
                out.push(*ch);
            }
            expand_replacement(replacement, &chars, &captures, &mut out);
            if end == start {
                // 零宽匹配前进 1 个字符避免死循环
                if end < chars.len() {
                    out.push(chars[end]);
                    search_pos = end + 1;
                } else {
                    break;
                }
            } else {
                search_pos = end;
            }
        }
        Ok(out)
    }

    fn match_from(
        &self,
        chars: &[char],
        start: usize,
        captures: &mut [Option<(usize, usize)>],
        steps: &mut usize,
    ) -> Result<Option<usize>, String> {
        let mut ends = Vec::new();
        self.eval(&self.root, chars, start, captures, steps, &mut ends)?;
        if let Some((end, best_caps)) = ends.into_iter().next() {
            captures.copy_from_slice(&best_caps);
            Ok(Some(end))
        } else {
            Ok(None)
        }
    }

    fn eval(
        &self,
        node: &Node,
        chars: &[char],
        pos: usize,
        captures: &[CaptureSpan],
        steps: &mut usize,
        results: &mut Vec<EvalBranch>,
    ) -> Result<(), String> {
        *steps += 1;
        if *steps > MAX_MATCH_STEPS {
            return Err("正则匹配复杂度过高，已中止以防卡死".to_string());
        }
        match node {
            Node::Empty => results.push((pos, captures.to_vec())),
            Node::AnchorStart => {
                if pos == 0 {
                    results.push((pos, captures.to_vec()));
                }
            }
            Node::AnchorEnd => {
                if pos == chars.len() {
                    results.push((pos, captures.to_vec()));
                }
            }
            Node::Atom(atom) => {
                if pos < chars.len() && atom.matches(chars[pos], self.ignore_case) {
                    results.push((pos + 1, captures.to_vec()));
                }
            }
            Node::Seq(items) => {
                self.eval_seq(items, chars, pos, captures, steps, results)?;
            }
            Node::Alt(branches) => {
                for branch in branches {
                    self.eval(branch, chars, pos, captures, steps, results)?;
                    if !results.is_empty() {
                        // 保留所有按优先序排好的分支结果，供外层序列回溯
                    }
                }
            }
            Node::Group { index, inner } => {
                let mut inner_results = Vec::new();
                self.eval(inner, chars, pos, captures, steps, &mut inner_results)?;
                for (end_pos, mut caps) in inner_results {
                    if *index < caps.len() {
                        caps[*index] = Some((pos, end_pos));
                    }
                    results.push((end_pos, caps));
                }
            }
            Node::Repeat {
                inner,
                min,
                max,
                lazy,
            } => {
                self.eval_repeat(inner, *min, *max, *lazy, 0, chars, pos, captures, steps, results)?;
            }
        }
        Ok(())
    }

    fn eval_seq(
        &self,
        items: &[Node],
        chars: &[char],
        pos: usize,
        captures: &[CaptureSpan],
        steps: &mut usize,
        results: &mut Vec<EvalBranch>,
    ) -> Result<(), String> {
        let Some((first, rest)) = items.split_first() else {
            results.push((pos, captures.to_vec()));
            return Ok(());
        };
        let mut first_res = Vec::new();
        self.eval(first, chars, pos, captures, steps, &mut first_res)?;
        for (mid_pos, mid_caps) in first_res {
            self.eval_seq(rest, chars, mid_pos, &mid_caps, steps, results)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_repeat(
        &self,
        inner: &Node,
        min: usize,
        max: Option<usize>,
        lazy: bool,
        count: usize,
        chars: &[char],
        pos: usize,
        captures: &[CaptureSpan],
        steps: &mut usize,
        results: &mut Vec<EvalBranch>,
    ) -> Result<(), String> {
        let can_stop = count >= min;
        let can_more = max.is_none_or(|limit| count < limit);

        if lazy && can_stop {
            results.push((pos, captures.to_vec()));
        }
        if can_more {
            let mut one_step = Vec::new();
            self.eval(inner, chars, pos, captures, steps, &mut one_step)?;
            for (next_pos, next_caps) in one_step {
                // 防止零宽重复项无限自旋
                if next_pos == pos && count >= min {
                    continue;
                }
                self.eval_repeat(
                    inner,
                    min,
                    max,
                    lazy,
                    count + 1,
                    chars,
                    next_pos,
                    &next_caps,
                    steps,
                    results,
                )?;
            }
        }
        if !lazy && can_stop {
            results.push((pos, captures.to_vec()));
        }
        Ok(())
    }
}

impl Atom {
    fn matches(&self, ch: char, ignore_case: bool) -> bool {
        match self {
            Atom::Any => ch != '\n',
            Atom::Literal(expected) => char_eq(ch, *expected, ignore_case),
            Atom::Digit(neg) => ch.is_ascii_digit() ^ *neg,
            Atom::Word(neg) => (ch.is_ascii_alphanumeric() || ch == '_') ^ *neg,
            Atom::Space(neg) => ch.is_whitespace() ^ *neg,
            Atom::Class { negated, items } => {
                let hit = items.iter().any(|item| match item {
                    ClassItem::Single(expected) => char_eq(ch, *expected, ignore_case),
                    ClassItem::Range(lo, hi) => {
                        if ignore_case {
                            let c = ch.to_ascii_lowercase();
                            c >= lo.to_ascii_lowercase() && c <= hi.to_ascii_lowercase()
                        } else {
                            ch >= *lo && ch <= *hi
                        }
                    }
                    ClassItem::Digit(neg) => ch.is_ascii_digit() ^ *neg,
                    ClassItem::Word(neg) => (ch.is_ascii_alphanumeric() || ch == '_') ^ *neg,
                    ClassItem::Space(neg) => ch.is_whitespace() ^ *neg,
                });
                hit ^ *negated
            }
        }
    }
}

fn char_eq(left: char, right: char, ignore_case: bool) -> bool {
    if !ignore_case {
        return left == right;
    }
    left.to_lowercase().eq(right.to_lowercase())
}

fn expand_replacement(
    template: &str,
    chars: &[char],
    captures: &[Option<(usize, usize)>],
    out: &mut String,
) {
    let tpl: Vec<char> = template.chars().collect();
    let mut idx = 0usize;
    while idx < tpl.len() {
        if tpl[idx] == '$' && idx + 1 < tpl.len() {
            let next = tpl[idx + 1];
            if next == '$' {
                out.push('$');
                idx += 2;
                continue;
            }
            if next == '{' {
                if let Some(close_rel) = tpl[idx + 2..].iter().position(|c| *c == '}') {
                    let num_str: String = tpl[idx + 2..idx + 2 + close_rel].iter().collect();
                    if let Ok(group_idx) = num_str.parse::<usize>() {
                        push_capture(group_idx, chars, captures, out);
                        idx = idx + 2 + close_rel + 1;
                        continue;
                    }
                }
            } else if let Some(digit) = next.to_digit(10) {
                push_capture(digit as usize, chars, captures, out);
                idx += 2;
                continue;
            }
        }
        out.push(tpl[idx]);
        idx += 1;
    }
}

fn push_capture(
    group_idx: usize,
    chars: &[char],
    captures: &[Option<(usize, usize)>],
    out: &mut String,
) {
    if let Some(Some((start, end))) = captures.get(group_idx) {
        for ch in &chars[*start..*end] {
            out.push(*ch);
        }
    }
}

struct Parser<'a> {
    chars: &'a [char],
    pos: usize,
    group_count: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_alt(&mut self) -> Result<Node, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.remove(0))
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<Node, String> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            items.push(self.parse_quantified()?);
        }
        match items.len() {
            0 => Ok(Node::Empty),
            1 => Ok(items.remove(0)),
            _ => Ok(Node::Seq(items)),
        }
    }

    fn parse_quantified(&mut self) -> Result<Node, String> {
        let mut node = self.parse_primary()?;
        loop {
            let (min, max) = match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    (0, None)
                }
                Some('+') => {
                    self.pos += 1;
                    (1, None)
                }
                Some('?') => {
                    self.pos += 1;
                    (0, Some(1))
                }
                Some('{') => {
                    if let Some(bounds) = self.try_parse_brace_quantifier() {
                        bounds
                    } else {
                        break;
                    }
                }
                _ => break,
            };
            let lazy = if self.peek() == Some('?') {
                self.pos += 1;
                true
            } else {
                false
            };
            node = Node::Repeat {
                inner: Box::new(node),
                min,
                max,
                lazy,
            };
        }
        Ok(node)
    }

    fn try_parse_brace_quantifier(&mut self) -> Option<(usize, Option<usize>)> {
        let save = self.pos;
        self.pos += 1; // '{'
        let min_str = self.take_digits();
        if min_str.is_empty() {
            self.pos = save;
            return None;
        }
        let min = min_str.parse::<usize>().ok()?;
        match self.peek() {
            Some('}') => {
                self.pos += 1;
                Some((min, Some(min)))
            }
            Some(',') => {
                self.pos += 1;
                let max_str = self.take_digits();
                if self.peek() != Some('}') {
                    self.pos = save;
                    return None;
                }
                self.pos += 1;
                if max_str.is_empty() {
                    Some((min, None))
                } else {
                    let max = max_str.parse::<usize>().ok()?;
                    if max < min {
                        self.pos = save;
                        return None;
                    }
                    Some((min, Some(max)))
                }
            }
            _ => {
                self.pos = save;
                None
            }
        }
    }

    fn take_digits(&mut self) -> String {
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                out.push(ch);
                self.pos += 1;
            } else {
                break;
            }
        }
        out
    }

    fn parse_primary(&mut self) -> Result<Node, String> {
        let Some(ch) = self.next() else {
            return Err("意外的正则结尾".to_string());
        };
        match ch {
            '^' => Ok(Node::AnchorStart),
            '$' => Ok(Node::AnchorEnd),
            '.' => Ok(Node::Atom(Atom::Any)),
            '(' => {
                let non_capturing = self.chars.get(self.pos) == Some(&'?')
                    && self.chars.get(self.pos + 1) == Some(&':');
                let group_idx = if non_capturing {
                    self.pos += 2;
                    None
                } else {
                    self.group_count += 1;
                    Some(self.group_count)
                };
                let inner = self.parse_alt()?;
                if self.next() != Some(')') {
                    return Err("正则缺少闭合右括号 ')'".to_string());
                }
                Ok(match group_idx {
                    Some(index) => Node::Group {
                        index,
                        inner: Box::new(inner),
                    },
                    None => inner,
                })
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            '*' | '+' | '?' => Err(format!("量词 '{ch}' 前缺少可匹配的表达式")),
            other => Ok(Node::Atom(Atom::Literal(other))),
        }
    }

    fn parse_escape(&mut self) -> Result<Node, String> {
        let Some(ch) = self.next() else {
            return Err("正则末尾存在孤立的反斜杠 '\\'".to_string());
        };
        Ok(Node::Atom(match ch {
            'd' => Atom::Digit(false),
            'D' => Atom::Digit(true),
            'w' => Atom::Word(false),
            'W' => Atom::Word(true),
            's' => Atom::Space(false),
            'S' => Atom::Space(true),
            't' => Atom::Literal('\t'),
            'n' => Atom::Literal('\n'),
            'r' => Atom::Literal('\r'),
            other => Atom::Literal(other),
        }))
    }

    fn parse_class(&mut self) -> Result<Node, String> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        while let Some(ch) = self.peek() {
            if ch == ']' && !first {
                self.pos += 1;
                return Ok(Node::Atom(Atom::Class { negated, items }));
            }
            first = false;
            self.pos += 1;
            if ch == '\\' {
                let Some(esc) = self.next() else {
                    return Err("字符类内存在孤立的反斜杠".to_string());
                };
                match esc {
                    'd' => items.push(ClassItem::Digit(false)),
                    'D' => items.push(ClassItem::Digit(true)),
                    'w' => items.push(ClassItem::Word(false)),
                    'W' => items.push(ClassItem::Word(true)),
                    's' => items.push(ClassItem::Space(false)),
                    'S' => items.push(ClassItem::Space(true)),
                    other => items.push(ClassItem::Single(other)),
                }
                continue;
            }
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|c| *c != ']') {
                self.pos += 1; // '-'
                let Some(end_ch) = self.next() else {
                    return Err("字符类范围未闭合".to_string());
                };
                let lo = ch.min(end_ch);
                let hi = ch.max(end_ch);
                items.push(ClassItem::Range(lo, hi));
            } else {
                items.push(ClassItem::Single(ch));
            }
        }
        Err("正则字符类缺少闭合 ']'".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regex_capture_groups_and_common_rename_patterns_work() {
        let re = LiteRegex::compile(r"IMG_(\d{4})_(\d+)", false).expect("编译");
        assert_eq!(
            re.replace_all("IMG_2026_001", "Photo_$1-$2").expect("替换"),
            "Photo_2026-001"
        );

        let spaces = LiteRegex::compile(r"\s+", false).expect("空白");
        assert_eq!(spaces.replace_all("a   b\tc", "_").expect("替换"), "a_b_c");

        let ci = LiteRegex::compile(r"^draft_", true).expect("忽略大小写");
        assert_eq!(ci.replace_all("DRAFT_report", "final_").expect("替换"), "final_report");

        let alt = LiteRegex::compile(r"(foo|bar)", false).expect("分支");
        assert_eq!(alt.replace_all("foo_and_bar", "[$1]").expect("替换"), "[foo]_and_[bar]");

        assert!(LiteRegex::compile(r"(unclosed", false).is_err());
    }
}
