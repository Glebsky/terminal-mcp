//! A JavaScript regular expression without the `u` flag, read the way V8 reads it. What was read is
//! written again in a few plain forms that leave nothing to the engine that runs it: a character is
//! spelled out, a class is a list of ranges, a named group is a numbered one, and what the `i` flag
//! means is settled here. A pattern V8 refuses is refused for the reason V8 gives.
use crate::text::js_space;
use std::sync::OnceLock;

/// The largest count V8 keeps in `{n,m}`. A larger one, or none, means there is no limit.
const INFINITY: u32 = i32::MAX.unsigned_abs();
/// What stands after the last unit of a pattern.
const END: char = char::MAX;
/// A unit outside ASCII: nothing the syntax knows.
const OTHER: char = '\u{fffd}';
/// Any unit but a line terminator: what `.` stands for.
const ANY: &str = r"[^\u000A\u000D\u2028\u2029]";
const DASH: u16 = 0x2D;

/// `Canonicalize` of ECMAScript for the `i` flag without the `u` flag: the upper case of a unit when
/// that is a single unit, except that nothing outside ASCII becomes ASCII. Two units are the same
/// letter exactly when this gives one unit for both.
pub fn canonical(unit: u16) -> u16 {
    static TABLE: OnceLock<Vec<u16>> = OnceLock::new();
    TABLE.get_or_init(|| (0..=u16::MAX).map(upper).collect())[usize::from(unit)]
}

fn upper(unit: u16) -> u16 {
    // Half of a surrogate pair is no letter.
    let Some(letter) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut upper = letter.to_uppercase();
    let (Some(first), None) = (upper.next(), upper.next()) else {
        return unit;
    };
    match u16::try_from(u32::from(first)) {
        Ok(upper) if unit < 128 || upper >= 128 => upper,
        _ => unit,
    }
}

/// The pattern for the engine, or the reason V8 gives for refusing it. With `fold`, which is the `i`
/// flag, the result is for a text whose every unit went through `canonical`.
pub fn translate(source: &[u16], fold: bool) -> Result<Vec<u32>, &'static str> {
    let (captures, named) = survey(source);
    let mut reader = Reader {
        source,
        at: 0,
        fold,
        captures,
        named,
        started: 0,
        open: Vec::new(),
        names: Vec::new(),
        wanted: Vec::new(),
        out: Vec::new(),
    };
    reader.pattern()?;
    Ok(reader.out)
}

/// How many capture groups a pattern has, and whether one of them has a name. V8 looks ahead for
/// both with a reading of its own, which knows escapes, classes and parentheses and nothing else.
fn survey(source: &[u16]) -> (u32, bool) {
    let is = |at: usize, sign: char| {
        source
            .get(at)
            .is_some_and(|unit| u32::from(*unit) == u32::from(sign))
    };
    let (mut captures, mut named, mut at) = (0, false, 0);
    while at < source.len() {
        at += 1;
        if is(at - 1, '\\') {
            at += 1;
        } else if is(at - 1, '[') {
            while at < source.len() {
                at += 1;
                if is(at - 1, '\\') {
                    at += 1;
                } else if is(at - 1, ']') {
                    break;
                }
            }
        } else if is(at - 1, '(') {
            if is(at, '?') {
                at += 1;
                if !is(at, '<') {
                    continue;
                }
                at += 1;
                if is(at, '=') || is(at, '!') {
                    continue;
                }
                named = true;
            }
            captures += 1;
        }
    }
    (captures, named)
}

/// A set of UTF-16 units.
struct Set(Vec<u64>);

impl Set {
    fn new() -> Self {
        Self(vec![0; 1 << 10])
    }

    fn add(&mut self, unit: u16) {
        self.0[usize::from(unit >> 6)] |= 1 << (unit & 63);
    }

    fn has(&self, unit: u16) -> bool {
        self.0[usize::from(unit >> 6)] >> (unit & 63) & 1 == 1
    }

    /// `\d`, `\s` or `\w`; with the capital letter, every unit that is not in it.
    fn kind(&mut self, letter: char) {
        let inside: fn(u16) -> bool = match letter.to_ascii_lowercase() {
            'd' => |unit| (0x30..=0x39).contains(&unit),
            's' => |unit| char::from_u32(u32::from(unit)).is_some_and(js_space),
            _ => |unit| {
                u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            },
        };
        for unit in 0..=u16::MAX {
            if inside(unit) == letter.is_ascii_lowercase() {
                self.add(unit);
            }
        }
    }

    /// The set as a class of the engine. With `fold` a unit is in the class when a member of the
    /// set is the same letter.
    fn write(&self, negated: bool, fold: bool, out: &mut Vec<u32>) {
        let mut letters = Set::new();
        if fold {
            for unit in (0..=u16::MAX).filter(|unit| self.has(*unit)) {
                letters.add(canonical(unit));
            }
        }
        let inside = |unit: u16| {
            if fold {
                letters.has(canonical(unit))
            } else {
                self.has(unit)
            }
        };
        out.push(u32::from('['));
        if negated {
            out.push(u32::from('^'));
        }
        let mut first = None;
        for unit in 0..=u16::MAX {
            let here = inside(unit);
            if here && first.is_none() {
                first = Some(unit);
            }
            // A range ends before a unit that is not in the set, and at the last unit of all.
            let last = match (here, unit) {
                (false, _) => unit.checked_sub(1),
                (true, u16::MAX) => Some(unit),
                (true, _) => None,
            };
            if let (Some(from), Some(to)) = (first, last) {
                spell(from, out);
                if to > from {
                    out.push(u32::from('-'));
                    spell(to, out);
                }
                first = None;
            }
        }
        out.push(u32::from(']'));
    }
}

/// A unit written so that the engine can read nothing else into it. Half of a surrogate pair goes
/// as it is: the engine would take two such escapes in a row for one character.
fn spell(unit: u16, out: &mut Vec<u32>) {
    if (0xD800..=0xDFFF).contains(&unit) {
        out.push(u32::from(unit));
    } else {
        out.extend(format!("\\u{unit:04X}").chars().map(u32::from));
    }
}

fn is_high(unit: u32) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn is_low(unit: u32) -> bool {
    (0xDC00..=0xDFFF).contains(&unit)
}

/// Whether a code point may start an identifier of JavaScript, or go on with one.
fn identifier(code: u32, start: bool) -> bool {
    let Some(letter) = char::from_u32(code) else {
        return false;
    };
    if letter.is_ascii() {
        return letter.is_ascii_alphabetic()
            || matches!(letter, '$' | '_')
            || (!start && letter.is_ascii_digit());
    }
    // ID_Start and ID_Continue of Unicode are XID_Start and XID_Continue and a few characters more.
    let more = matches!(
        letter,
        '\u{37a}' | '\u{309b}' | '\u{309c}' | '\u{fc5e}'..='\u{fc63}' | '\u{fdfa}' | '\u{fdfb}'
    ) || (('\u{fe70}'..='\u{fe7e}').contains(&letter) && code.is_multiple_of(2));
    if start {
        more || unicode_ident::is_xid_start(letter)
            || matches!(letter, '\u{e33}' | '\u{eb3}' | '\u{ff9e}' | '\u{ff9f}')
    } else {
        more || unicode_ident::is_xid_continue(letter) || matches!(letter, '\u{200c}' | '\u{200d}')
    }
}

/// What a quantifier would repeat.
enum Atom {
    /// A term a quantifier may follow.
    Term,
    /// Nothing at all: a reference to the group it stands in. V8 leaves it out, and with it the
    /// quantifier that follows.
    Nothing,
    /// A lookbehind, which takes no quantifier.
    Behind,
}

/// A group that is open.
struct Group {
    behind: bool,
    /// The number of a capture group, and the name of a named one.
    capture: Option<(u32, Option<Vec<u32>>)>,
}

struct Reader<'a> {
    source: &'a [u16],
    at: usize,
    fold: bool,
    /// Capture groups in the whole pattern, and whether one of them has a name.
    captures: u32,
    named: bool,
    /// Capture groups opened so far.
    started: u32,
    open: Vec<Group>,
    /// The named groups that are closed, each with its number.
    names: Vec<(Vec<u32>, u32)>,
    /// Each `\k<name>` and the place in `out` for the number of its group.
    wanted: Vec<(Vec<u32>, usize)>,
    out: Vec<u32>,
}

impl Reader<'_> {
    /// The unit at `at` as the syntax sees it.
    fn sign(&self, at: usize) -> char {
        match self.source.get(at) {
            None => END,
            Some(&unit) => u8::try_from(unit)
                .ok()
                .filter(u8::is_ascii)
                .map_or(OTHER, char::from),
        }
    }

    fn push(&mut self, text: &str) {
        self.out.extend(text.chars().map(u32::from));
    }

    /// A unit that stands for itself, in the case the text will have.
    fn literal(&mut self, unit: u16) {
        let unit = if self.fold { canonical(unit) } else { unit };
        spell(unit, &mut self.out);
    }

    /// The terms of a pattern, each with the quantifier that may follow it (`ParseDisjunction` of V8).
    fn pattern(&mut self) -> Result<(), &'static str> {
        loop {
            let sign = self.sign(self.at);
            let atom = match sign {
                END if self.open.is_empty() => return self.references(),
                END => return Err("Unterminated group"),
                ')' => self.close()?,
                '|' | '^' | '$' => {
                    self.out.push(u32::from(sign));
                    self.at += 1;
                    continue;
                }
                '*' | '+' | '?' => return Err("Nothing to repeat"),
                '.' => {
                    self.push(ANY);
                    self.at += 1;
                    Atom::Term
                }
                '(' => {
                    self.group()?;
                    continue;
                }
                '[' => {
                    self.class()?;
                    Atom::Term
                }
                '\\' => match self.sign(self.at + 1) {
                    END => return Err("\\ at end of pattern"),
                    // An assertion takes no quantifier: what follows it starts a new term.
                    'b' | 'B' => {
                        let letter = u32::from(self.source[self.at + 1]);
                        self.out.extend([u32::from('\\'), letter]);
                        self.at += 2;
                        continue;
                    }
                    '1'..='9' => self.numbered(),
                    kind @ ('d' | 'D' | 's' | 'S' | 'w' | 'W') => {
                        let mut set = Set::new();
                        set.kind(kind);
                        set.write(false, self.fold, &mut self.out);
                        self.at += 2;
                        Atom::Term
                    }
                    'k' if self.named => self.reference()?,
                    _ => {
                        let unit = self.escape(false)?;
                        self.literal(unit);
                        Atom::Term
                    }
                },
                '{' if self.interval(self.at).is_some() => return Err("Nothing to repeat"),
                _ => {
                    let unit = self.source[self.at];
                    self.literal(unit);
                    self.at += 1;
                    Atom::Term
                }
            };
            self.quantifier(&atom)?;
        }
    }

    /// `)`: the group that is open ends. A named group gets its name only now, as in V8, so a
    /// mistake inside it is noticed before a name that is taken.
    fn close(&mut self) -> Result<Atom, &'static str> {
        let Some(group) = self.open.pop() else {
            return Err("Unmatched ')'");
        };
        if let Some((number, Some(name))) = group.capture {
            if self.names.iter().any(|(known, _)| *known == name) {
                return Err("Duplicate capture group name");
            }
            self.names.push((name, number));
        }
        self.push(")");
        self.at += 1;
        Ok(if group.behind {
            Atom::Behind
        } else {
            Atom::Term
        })
    }

    /// `(` and the kind of group it opens (`ParseOpenParenthesis` of V8).
    fn group(&mut self) -> Result<(), &'static str> {
        self.at += 1;
        let mut group = Group {
            behind: false,
            capture: None,
        };
        let opening = if self.sign(self.at) == '?' {
            match (self.sign(self.at + 1), self.sign(self.at + 2)) {
                (':', _) => {
                    self.at += 2;
                    "(?:"
                }
                ('=', _) => {
                    self.at += 2;
                    "(?="
                }
                ('!', _) => {
                    self.at += 2;
                    "(?!"
                }
                ('<', '=') => {
                    self.at += 3;
                    group.behind = true;
                    "(?<="
                }
                ('<', '!') => {
                    self.at += 3;
                    group.behind = true;
                    "(?<!"
                }
                ('<', _) => {
                    self.at += 2;
                    self.started += 1;
                    let name = self.name()?;
                    group.capture = Some((self.started, Some(name)));
                    "("
                }
                _ => return Err("Invalid group"),
            }
        } else {
            self.started += 1;
            group.capture = Some((self.started, None));
            "("
        };
        self.push(opening);
        self.open.push(group);
        Ok(())
    }

    /// A class from its `[` (`ParseCharacterClass` of V8).
    fn class(&mut self) -> Result<(), &'static str> {
        self.at += 1;
        let negated = self.sign(self.at) == '^';
        self.at += usize::from(negated);
        let mut set = Set::new();
        while !matches!(self.sign(self.at), END | ']') {
            let first = self.member(&mut set)?;
            // The members read in this round that are not the two ends of a range.
            let mut alone = vec![first];
            if self.sign(self.at) == '-' {
                self.at += 1;
                match self.sign(self.at) {
                    // The class has no end, which is said below.
                    END => break,
                    ']' => alone.push(Some(DASH)),
                    _ => match (first, self.member(&mut set)?) {
                        (Some(first), Some(second)) if first > second => {
                            return Err("Range out of order in character class");
                        }
                        (Some(first), Some(second)) => {
                            (first..=second).for_each(|unit| set.add(unit));
                            alone.clear();
                        }
                        // `\d` and its kind are no end of a range: the dash is a dash.
                        (_, second) => alone.extend([Some(DASH), second]),
                    },
                }
            }
            alone.into_iter().flatten().for_each(|unit| set.add(unit));
        }
        if self.sign(self.at) == END {
            return Err("Unterminated character class");
        }
        self.at += 1;
        set.write(negated, self.fold, &mut self.out);
        Ok(())
    }

    /// One member of a class: a unit, or None for `\d` and its kind, which went into the set whole
    /// (`ParseClassEscape` of V8). Something stands at `at`.
    fn member(&mut self, set: &mut Set) -> Result<Option<u16>, &'static str> {
        if self.sign(self.at) != '\\' {
            self.at += 1;
            return Ok(Some(self.source[self.at - 1]));
        }
        match self.sign(self.at + 1) {
            END => Err("\\ at end of pattern"),
            'b' => {
                self.at += 2;
                Ok(Some(0x08))
            }
            kind @ ('d' | 'D' | 's' | 'S' | 'w' | 'W') => {
                self.at += 2;
                set.kind(kind);
                Ok(None)
            }
            _ => self.escape(true).map(Some),
        }
    }

    /// A character written with a backslash (`ParseCharacterEscape` of V8). `at` is at the backslash
    /// and something follows it.
    fn escape(&mut self, class: bool) -> Result<u16, &'static str> {
        let next = self.source[self.at + 1];
        let (unit, length) = match self.sign(self.at + 1) {
            'f' => (0x0C, 2),
            'n' => (0x0A, 2),
            'r' => (0x0D, 2),
            't' => (0x09, 2),
            'v' => (0x0B, 2),
            'c' => match self.sign(self.at + 2) {
                letter
                    if letter.is_ascii_alphabetic()
                        || (class && (letter.is_ascii_digit() || letter == '_')) =>
                {
                    (self.source[self.at + 2] & 0x1F, 3)
                }
                // No control letter follows: the backslash is itself and `c` is read after it.
                _ => (0x5C, 1),
            },
            '0'..='7' => return Ok(self.octal()),
            'x' => self
                .hex(self.at + 2, 2)
                .map_or((next, 2), |value| (value, 4)),
            'u' => self
                .hex(self.at + 2, 4)
                .map_or((next, 2), |value| (value, 6)),
            'k' if self.named => return Err("Invalid escape"),
            _ => (next, 2),
        };
        self.at += length;
        Ok(unit)
    }

    /// A legacy octal escape from the backslash at `at`: up to three digits while the number stays
    /// below 256.
    fn octal(&mut self) -> u16 {
        let digit = |at: usize| self.sign(at).to_digit(8);
        let mut value = digit(self.at + 1).unwrap_or(0);
        let mut end = self.at + 2;
        if let Some(second) = digit(end) {
            value = value * 8 + second;
            end += 1;
            if let Some(third) = digit(end).filter(|_| value < 32) {
                value = value * 8 + third;
                end += 1;
            }
        }
        self.at = end;
        u16::try_from(value).unwrap_or(u16::MAX)
    }

    /// `count` hexadecimal digits at `at`, as a number.
    fn hex(&self, at: usize, count: usize) -> Option<u16> {
        (at..at + count).try_fold(0u16, |value, at| {
            let digit = self.sign(at).to_digit(16)?;
            Some(value << 4 | u16::try_from(digit).ok()?)
        })
    }

    /// `\1` to `\9` outside a class: a reference to the group with that number when the pattern has
    /// so many groups, otherwise a character.
    fn numbered(&mut self) -> Atom {
        let (mut end, mut number) = (self.at + 1, 0u32);
        while let Some(digit) = self.sign(end).to_digit(10) {
            number = number.saturating_mul(10).saturating_add(digit);
            end += 1;
        }
        if number > self.captures {
            let unit = match self.source[self.at + 1] {
                digit @ (0x38 | 0x39) => {
                    self.at += 2;
                    digit
                }
                _ => self.octal(),
            };
            self.literal(unit);
            return Atom::Term;
        }
        self.at = end;
        // Inside its own group there is nothing to refer to yet.
        let own = |group: &Group| matches!(group.capture, Some((known, _)) if known == number);
        if self.open.iter().any(own) {
            return Atom::Nothing;
        }
        self.push(&format!("\\{number}"));
        Atom::Term
    }

    /// `\k` in a pattern with a named group: a reference to the group of that name.
    fn reference(&mut self) -> Result<Atom, &'static str> {
        if self.sign(self.at + 2) != '<' {
            return Err("Invalid named reference");
        }
        self.at += 3;
        let name = self.name()?;
        // Inside its own group there is nothing to refer to yet.
        let own =
            |group: &Group| matches!(&group.capture, Some((_, Some(known))) if *known == name);
        if self.open.iter().any(own) {
            return Ok(Atom::Nothing);
        }
        self.push("\\");
        self.wanted.push((name, self.out.len()));
        Ok(Atom::Term)
    }

    /// A group name from `at` to its `>`, as code points: an identifier of JavaScript, in which a
    /// character may be spelled `\uXXXX` or `\u{X}`.
    fn name(&mut self) -> Result<Vec<u32>, &'static str> {
        let mut name = Vec::new();
        loop {
            let code = if self.sign(self.at) == '\\' && self.sign(self.at + 1) == 'u' {
                self.at += 2;
                self.code_point().ok_or("Invalid Unicode escape")?
            } else {
                let Some(&unit) = self.source.get(self.at) else {
                    return Err("Invalid capture group name");
                };
                self.at += 1;
                let unit = u32::from(unit);
                match self.source.get(self.at).map(|low| u32::from(*low)) {
                    Some(low) if is_high(unit) && is_low(low) => {
                        self.at += 1;
                        0x1_0000 + ((unit - 0xD800) << 10) + (low - 0xDC00)
                    }
                    _ => unit,
                }
            };
            if code == u32::from('\\') {
                return Err("Invalid capture group name");
            }
            if name.is_empty() {
                if !identifier(code, true) {
                    return Err("Invalid capture group name");
                }
            } else if code == u32::from('>') {
                return Ok(name);
            } else if !identifier(code, false) {
                return Err("Invalid capture group name");
            }
            name.push(code);
        }
    }

    /// What follows `\u` in a group name: `{X}`, four hexadecimal digits, or two such escapes that
    /// make a surrogate pair.
    fn code_point(&mut self) -> Option<u32> {
        if self.sign(self.at) == '{' {
            let (mut end, mut code) = (self.at + 1, 0u32);
            while let Some(digit) = self.sign(end).to_digit(16) {
                code = code * 16 + digit;
                if code > 0x10_FFFF {
                    return None;
                }
                end += 1;
            }
            if end == self.at + 1 || self.sign(end) != '}' {
                return None;
            }
            self.at = end + 1;
            return Some(code);
        }
        let first = u32::from(self.hex(self.at, 4)?);
        self.at += 4;
        if is_high(first) && self.sign(self.at) == '\\' && self.sign(self.at + 1) == 'u' {
            let second = self.hex(self.at + 2, 4).map(u32::from);
            if let Some(second) = second.filter(|unit| is_low(*unit)) {
                self.at += 6;
                return Some(0x1_0000 + ((first - 0xD800) << 10) + (second - 0xDC00));
            }
        }
        Some(first)
    }

    /// `{n}`, `{n,}` or `{n,m}` at `at`: the two counts as V8 keeps them and where it ends. Anything
    /// else that starts with `{` is ordinary text.
    fn interval(&self, at: usize) -> Option<(u32, u32, usize)> {
        let number = |mut at: usize| {
            let (start, mut value) = (at, 0u32);
            while let Some(digit) = self.sign(at).to_digit(10) {
                value = value.saturating_mul(10).saturating_add(digit).min(INFINITY);
                at += 1;
            }
            (at > start).then_some((value, at))
        };
        let (least, mut at) = number(at + 1)?;
        let mut most = least;
        if self.sign(at) == ',' {
            at += 1;
            most = INFINITY;
            if let Some((value, end)) = number(at) {
                (most, at) = (value, end);
            }
        }
        (self.sign(at) == '}').then_some((least, most, at + 1))
    }

    /// The quantifier after a term, when there is one.
    fn quantifier(&mut self, atom: &Atom) -> Result<(), &'static str> {
        let start = self.out.len();
        match self.sign(self.at) {
            sign @ ('*' | '+' | '?') => {
                self.out.push(u32::from(sign));
                self.at += 1;
            }
            '{' => {
                let Some((least, most, end)) = self.interval(self.at) else {
                    return Ok(());
                };
                if most < least {
                    return Err("numbers out of order in {} quantifier");
                }
                self.at = end;
                self.push(&if most >= INFINITY {
                    format!("{{{least},}}")
                } else if most == least {
                    format!("{{{least}}}")
                } else {
                    format!("{{{least},{most}}}")
                });
            }
            _ => return Ok(()),
        }
        if self.sign(self.at) == '?' {
            self.out.push(u32::from('?'));
            self.at += 1;
        }
        match atom {
            Atom::Term => Ok(()),
            Atom::Nothing => {
                self.out.truncate(start);
                Ok(())
            }
            Atom::Behind => Err("Invalid quantifier"),
        }
    }

    /// The end of the pattern: every `\k<name>` gets the number of its group, the last one first so
    /// that the places of the others hold.
    fn references(&mut self) -> Result<(), &'static str> {
        for (name, at) in std::mem::take(&mut self.wanted).into_iter().rev() {
            let Some((_, number)) = self.names.iter().find(|(known, _)| *known == name) else {
                return Err("Invalid named capture referenced");
            };
            let digits: Vec<u32> = number.to_string().chars().map(u32::from).collect();
            self.out.splice(at..at, digits);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(pattern: &str, fold: bool) -> String {
        let source: Vec<u16> = pattern.encode_utf16().collect();
        match translate(&source, fold) {
            Ok(out) => out
                .iter()
                .map(|code| char::from_u32(*code).unwrap_or('?'))
                .collect(),
            Err(reason) => format!("refused: {reason}"),
        }
    }

    #[test]
    fn two_units_are_one_letter_when_their_canonical_form_is_the_same() {
        let unit = |letter: char| u16::try_from(u32::from(letter)).unwrap_or_default();
        for (letter, expected) in [
            ('a', 'A'),
            ('A', 'A'),
            ('1', '1'),
            ('\u{44f}', '\u{42f}'),
            ('\u{ff}', '\u{178}'),
            ('\u{b5}', '\u{39c}'),
            ('\u{3c2}', '\u{3a3}'),
            ('\u{1c5}', '\u{1c4}'),
            // Nothing outside ASCII is an ASCII letter: the long s, the dotless i, the kelvin sign.
            ('\u{17f}', '\u{17f}'),
            ('\u{131}', '\u{131}'),
            ('\u{212a}', '\u{212a}'),
            // A letter whose upper case is two letters stays as it is.
            ('\u{df}', '\u{df}'),
            ('\u{1f80}', '\u{1f80}'),
            ('\u{149}', '\u{149}'),
        ] {
            assert_eq!(canonical(unit(letter)), unit(expected), "{letter}");
        }
        assert_eq!(canonical(0xD83D), 0xD83D);
        // The form of a form is itself, which is what lets a class be written by its forms.
        for unit in 0..=u16::MAX {
            assert_eq!(canonical(canonical(unit)), canonical(unit), "{unit:04X}");
        }
    }

    #[test]
    fn a_pattern_is_written_again_in_plain_forms() {
        for (pattern, fold, expected) in [
            ("ab", false, r"\u0061\u0062"),
            ("ab", true, r"\u0041\u0042"),
            (
                r"\x41\u0062\101\cJ\q",
                false,
                r"\u0041\u0062\u0041\u000A\u0071",
            ),
            ("[a-c]", false, r"[\u0061-\u0063]"),
            ("[a-c]", true, r"[\u0041-\u0043\u0061-\u0063]"),
            ("[^k]", true, r"[^\u004B\u006B]"),
            (r"\d+", false, r"[\u0030-\u0039]+"),
            ("a.b", false, r"\u0061[^\u000A\u000D\u2028\u2029]\u0062"),
            (r"(?<n>x)\k<n>(?:y)\1", false, r"(\u0078)\1(?:\u0079)\1"),
            (r"\k<n>(?<n>x)", false, r"\1(\u0078)"),
            (r"(a\1*)\2", false, r"(\u0061)\u0002"),
            (
                "a{2,}?b{3}c{1,99999999999}",
                false,
                r"\u0061{2,}?\u0062{3}\u0063{1,}",
            ),
            ("^a|b$", false, r"^\u0061|\u0062$"),
            (r"\bx\B", false, r"\b\u0078\B"),
            (
                "(?=a)(?!b)(?<=c)(?<!d)",
                false,
                r"(?=\u0061)(?!\u0062)(?<=\u0063)(?<!\u0064)",
            ),
            ("[]", false, "[]"),
            ("[^]", true, "[^]"),
            ("(?i:a)", false, "refused: Invalid group"),
        ] {
            assert_eq!(plain(pattern, fold), expected, "{pattern}");
        }
        // Half of a surrogate pair goes as it is.
        let face: Vec<u16> = "\u{1f600}".encode_utf16().collect();
        assert_eq!(translate(&face, true), Ok(vec![0xD83D, 0xDE00]));
    }
}
