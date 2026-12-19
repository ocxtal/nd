// @file eval.rs
// @author Hajime Suzuki
// @brief integer math expression evaluator (for command-line arguments)

use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::iter::Peekable;
use std::ops::Range;

use crate::eval::Token::*;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Val(i64),
    Op(char),
    Prefix(char), // unary op; '+', '-', '!', '~' (TODO: add deref operator '*')
    Paren(char),
    Var(usize, i64),
    VarArr(usize),
}

#[derive(Copy, Clone)]
pub struct VarAttr {
    pub id: usize,
    pub is_array: bool,
}

fn is_unary(c: char) -> bool {
    c == '+' || c == '-' || c == '!' || c == '~'
}

fn is_muldiv(c: char) -> bool {
    c == '*' || c == '/' || c == '%'
}

fn is_addsub(c: char) -> bool {
    c == '+' || c == '-' || c == '#' || c == '~' // '~' is the reversed-subtraction operator
}

fn is_shift(c: char) -> bool {
    c == '<' || c == '>'
}

fn is_cmp(c: char) -> bool {
    c == 'g' || c == 'G' || c == 'l' || c == 'L' // >, >=, <, <=
}

fn is_pow(c: char) -> bool {
    c == '@'
}

fn precedence(c: char) -> usize {
    // smaller value binds tighter. follows C except for '@'
    match c {
        c if is_muldiv(c) => 1,
        c if is_addsub(c) => 2,
        c if is_shift(c) => 3,
        c if is_pow(c) => 4,
        c if is_cmp(c) => 5,
        '&' => 6,
        '^' => 7,
        '|' => 8,
        _ => 0,
    }
}

fn latter_precedes(former: &Token, latter: &Token) -> bool {
    match (former, latter) {
        (&Prefix(_), &Op(latter)) => is_pow(latter),
        (&Op(former), &Op(latter)) => {
            if is_pow(former) && is_pow(latter) {
                return true; // right-associative
            }
            precedence(latter) < precedence(former)
        }
        _ => true,
    }
}

#[test]
fn test_precedence() {
    assert!(!latter_precedes(&Op('*'), &Op('*')));
    assert!(!latter_precedes(&Op('*'), &Op('/')));
    assert!(!latter_precedes(&Op('*'), &Op('%')));
    assert!(!latter_precedes(&Op('/'), &Op('*')));
    assert!(!latter_precedes(&Op('%'), &Op('*')));

    assert!(!latter_precedes(&Op('*'), &Op('+')));
    assert!(!latter_precedes(&Op('*'), &Op('+')));
    assert!(!latter_precedes(&Op('*'), &Op('+')));
    assert!(!latter_precedes(&Op('/'), &Op('+')));
    assert!(!latter_precedes(&Op('%'), &Op('+')));

    assert!(latter_precedes(&Op('+'), &Op('*')));
    assert!(latter_precedes(&Op('+'), &Op('*')));
    assert!(latter_precedes(&Op('+'), &Op('*')));
    assert!(latter_precedes(&Op('+'), &Op('/')));
    assert!(latter_precedes(&Op('+'), &Op('%')));

    assert!(!latter_precedes(&Op('+'), &Op('+')));
    assert!(!latter_precedes(&Op('-'), &Op('+')));
    assert!(!latter_precedes(&Op('+'), &Op('-')));

    assert!(!latter_precedes(&Op('*'), &Op('<')));
    assert!(latter_precedes(&Op('<'), &Op('*')));
    assert!(!latter_precedes(&Op('+'), &Op('<')));
    assert!(latter_precedes(&Op('<'), &Op('+')));
    assert!(!latter_precedes(&Op('<'), &Op('>')));

    assert!(!latter_precedes(&Op('*'), &Op('@')));
    assert!(latter_precedes(&Op('@'), &Op('*')));
    assert!(!latter_precedes(&Op('+'), &Op('@')));
    assert!(latter_precedes(&Op('@'), &Op('+')));
    assert!(latter_precedes(&Op('@'), &Op('@')));

    assert!(!latter_precedes(&Op('+'), &Op('g')));
    assert!(latter_precedes(&Op('g'), &Op('+')));
    assert!(!latter_precedes(&Op('@'), &Op('g')));
    assert!(latter_precedes(&Op('g'), &Op('@')));
    assert!(!latter_precedes(&Op('g'), &Op('g')));

    assert!(!latter_precedes(&Prefix('+'), &Op('*')));
    assert!(!latter_precedes(&Prefix('+'), &Op('+')));
    assert!(!latter_precedes(&Prefix('+'), &Op('<')));
    assert!(!latter_precedes(&Prefix('+'), &Op('g')));
    assert!(latter_precedes(&Prefix('+'), &Op('@')));
}

fn parse_op<I>(first: char, it: &mut Peekable<I>) -> Option<Token>
where
    I: Iterator<Item = char>,
{
    // "<<" or ">>"
    if first == '<' || first == '>' {
        let next = *it.peek()?;
        if first != next {
            if next == '=' {
                it.next()?;
                return Some(Op(if first == '>' { 'G' } else { 'L' }));
            }
            return Some(Op(if first == '>' { 'g' } else { 'l' }));
        }
        it.next()?;
        return Some(Op(first));
    }

    // temporarily disabled
    // // "**"
    // if first == '*' && *it.peek()? == '*' {
    //     it.next()?;
    //     return Some(Op('@'));
    // }
    Some(Op(first))
}

fn parse_char(c: char, num_base: i64) -> Option<(bool, i64)> {
    if c == '_' {
        return Some((true, 0));
    }
    if c.is_ascii_digit() {
        return Some((false, (c as i64) - ('0' as i64)));
    }
    // alphabets are digits only in hexadecimal numbers; otherwise they are suffixes (e.g., "E" and "Ei")
    if num_base != 16 {
        return None;
    }
    if ('a'..='f').contains(&c) {
        return Some((false, (c as i64) - ('a' as i64) + 10));
    }
    if ('A'..='F').contains(&c) {
        return Some((false, (c as i64) - ('A' as i64) + 10));
    }

    // if c == '.' {
    //     eprintln!("fractional numbers are not supported for this option.");
    // }
    None
}

fn parse_prefix<I>(n: u32, it: &mut Peekable<I>) -> Option<i64>
where
    I: Iterator<Item = char>,
{
    it.next()?;
    let mut prefix_base: i64 = 1000;

    if let Some(&'i') = it.peek() {
        it.next()?;
        prefix_base = 1024;
    };

    prefix_base.checked_pow(n)
}

fn parse_val<I>(first: char, it: &mut Peekable<I>) -> Option<Token>
where
    I: Iterator<Item = char>,
{
    let tolower = |c: char| {
        if c.is_ascii_uppercase() {
            std::char::from_u32(c as u32 - ('A' as u32) + ('a' as u32)).unwrap()
        } else {
            c
        }
    };

    #[rustfmt::skip]
    let (first, num_base) = if first != '0' {
        (first, 10)
    } else {
        match it.peek() {
            Some(&x) if tolower(x) == 'b' => { it.next()?; (it.next()?, 2) }
            Some(&x) if tolower(x) == 'o' => { it.next()?; (it.next()?, 8) }
            Some(&x) if tolower(x) == 'd' => { it.next()?; (it.next()?, 10) }
            Some(&x) if tolower(x) == 'x' => { it.next()?; (it.next()?, 16) }
            _ => (first, 8),
        }
    };

    // filler character, '_', must not appear at the head or tail, and must not appear contiguously.
    let (skip, digit) = parse_char(first, num_base)?;
    if skip {
        return None;
    }

    let mut val: i64 = 0;
    let mut push_digit = |digit: i64| -> Option<()> {
        if digit >= num_base {
            return None;
        }
        val = val.checked_mul(num_base)?.checked_add(digit)?;
        Some(())
    };
    push_digit(digit)?;

    let mut prev_skip = false;
    while let Some((skip, digit)) = parse_char(*it.peek().unwrap_or(&'\n'), num_base) {
        if skip && prev_skip {
            return None;
        }
        if !skip {
            push_digit(digit)?;
        }
        prev_skip = skip;
        it.next()?;
    }
    if prev_skip {
        return None;
    }

    let scaler = match it.peek() {
        Some(&x) if tolower(x) == 'k' => parse_prefix(1, it)?,
        Some(&x) if tolower(x) == 'm' => parse_prefix(2, it)?,
        Some(&x) if tolower(x) == 'g' => parse_prefix(3, it)?,
        Some(&x) if tolower(x) == 't' => parse_prefix(4, it)?,
        Some(&x) if tolower(x) == 'e' => parse_prefix(6, it)?, // exa (10^18 or 2^60)
        _ => 1,
    };

    Some(Val(val.checked_mul(scaler)?))
}

fn parse_var<I>(first: char, vars: Option<&HashMap<&[u8], VarAttr>>, it: &mut Peekable<I>) -> Option<Token>
where
    I: Iterator<Item = char>,
{
    let mut v = vec![first as u8];
    while let Some(x @ ('a'..='z' | 'A'..='Z' | '0'..='9')) = it.peek() {
        v.push(*x as u8);
        it.next()?;
    }

    let var = vars?.get(v.as_slice())?;
    if var.is_array {
        Some(VarArr(var.id))
    } else {
        Some(Var(var.id, 1))
    }
}

#[allow(clippy::unused_peekable)]
fn tokenize(input: &str, vars: Option<&HashMap<&[u8], VarAttr>>) -> Result<Vec<Token>> {
    let mut tokens = vec![Paren('(')];

    let mut it = input.chars().peekable();
    while let Some(x) = it.next() {
        match x {
            ' ' | '\t' | '\n' | '\r' => {
                continue;
            }
            '(' | ')' | '[' | ']' => {
                tokens.push(Paren(x));
            }
            '+' | '-' | '~' | '!' | '*' | '/' | '%' | '&' | '|' | '^' | '<' | '>' | '@' => {
                tokens.push(parse_op(x, &mut it).with_context(|| format!("parsing failed at an operator in {input:?}"))?);
            }
            '0'..='9' => {
                tokens.push(parse_val(x, &mut it).with_context(|| format!("parsing failed at a value in {input:?}"))?);
            }
            x @ ('a'..='z' | 'A'..='Z') => {
                tokens.push(parse_var(x, vars, &mut it).with_context(|| format!("parsing failed at a variable in {input:?}"))?);
            }
            _ => {
                return Err(anyhow!("unexpected char {:?} found in {:?}", x, input));
            }
        }
    }
    tokens.push(Paren(')'));

    Ok(tokens)
}

fn mark_prefices(tokens: &mut [Token]) -> Option<()> {
    let mut tokens = tokens;
    while tokens.len() > 1 {
        let (former, latter) = tokens.split_at_mut(1);
        match (former[0], latter[0]) {
            // fixup unary op
            (Op(_) | Paren('('), Op(y)) if is_unary(y) => {
                latter[0] = Prefix(if y == '~' { '!' } else { y });
            }
            // prefix followed by an expression
            (Prefix(_), Val(_) | Var(_, _) | VarArr(_) | Paren('(')) => {}
            // binary op; lhs and rhs
            // ('!' and '~' are prefix-only; binary '~' is reserved for internal use)
            (Val(_) | Var(_, _) | Paren(']' | ')'), Op(x)) if x != '!' && x != '~' => {}
            (Op(_), Val(_) | Var(_, _) | VarArr(_) | Paren('(')) => {}
            // parentheses inner
            (Paren('(' | '['), Val(_) | Var(_, _) | VarArr(_) | Paren('(')) => {}
            (Val(_) | Var(_, _) | Paren(']' | ')'), Paren(']' | ')')) => {}
            // opening bracket must follow array variable
            (VarArr(_), Paren('[')) => {}
            // otherwise invalid
            _ => {
                return None;
            }
        }

        tokens = latter;
    }

    Some(())
}

fn expand_and_push_op(op: &Token, lhs: usize, rpn: &mut Vec<(Token, usize)>) {
    match op {
        Op('g') => rpn.extend_from_slice(&[(Op('-'), lhs), (Val(-1), 0), (Op('+'), 2), (Prefix('G'), 1)]),
        Op('G') => rpn.extend_from_slice(&[(Op('-'), lhs), (Prefix('G'), 1)]),
        Op('l') => rpn.extend_from_slice(&[(Op('~'), lhs), (Val(-1), 0), (Op('+'), 2), (Prefix('G'), 1)]),
        Op('L') => rpn.extend_from_slice(&[(Op('~'), lhs), (Prefix('G'), 1)]),
        _ => rpn.push((*op, lhs)),
    }
}

fn sort_into_rpn(tokens: &[Token]) -> Option<Vec<(Token, usize)>> {
    let mut rpn = Vec::new();
    let mut op_stack = Vec::new();

    let calc_lhs = |op: &Token, i: usize, len: usize| -> usize {
        match op {
            Prefix(_) => 1,
            Op(_) | VarArr(_) => len - i + 1,
            _ => 0,
        }
    };

    for &token in tokens {
        match token {
            Val(_) | Var(_, _) => {
                // non-array variable is handled the same as values
                rpn.push((token, 0));
            }
            Prefix(_) | VarArr(_) | Paren('(' | '[') => {
                op_stack.push((token, rpn.len() + 1));
            }
            Op(op) => {
                while let Some(&(former_op, _)) = op_stack.last() {
                    if latter_precedes(&former_op, &Op(op)) {
                        break;
                    }
                    let (op, i) = op_stack.pop()?;
                    expand_and_push_op(&op, calc_lhs(&op, i, rpn.len()), &mut rpn);
                }
                op_stack.push((Op(op), rpn.len()));
            }
            Paren(x @ (')' | ']')) => {
                let other = if x == ']' { '[' } else { '(' };
                loop {
                    let (op, i) = op_stack.pop()?;
                    if op == Paren(other) {
                        break;
                    }
                    expand_and_push_op(&op, calc_lhs(&op, i, rpn.len()), &mut rpn);
                }
                if x == ']' {
                    let (op, i) = op_stack.pop()?;
                    expand_and_push_op(&op, calc_lhs(&op, i, rpn.len()), &mut rpn);
                }
            }
            _ => {
                return None;
            }
        }
    }

    if !op_stack.is_empty() {
        return None;
    }

    Some(rpn)
}

#[test]
fn test_sort_into_rpn() {
    macro_rules! test {
        ( $input: expr, $expected: expr ) => {{
            let mut v = vec![Paren('(')];
            v.extend_from_slice($input.as_slice());
            v.push(Paren(')'));

            let rpn = sort_into_rpn(&v).unwrap();
            assert_eq!(&rpn, $expected.as_slice());
        }};
    }

    // empty
    test!([], []);

    // the simplest unary and binary ops
    test!([Prefix('-'), Val(2)], [(Val(2), 0), (Prefix('-'), 1)]);
    test!([Val(2), Op('-'), Val(3)], [(Val(2), 0), (Val(3), 0), (Op('-'), 2)]);

    // chained unary ops
    test!(
        [Prefix('-'), Prefix('-'), Val(2)],
        [(Val(2), 0), (Prefix('-'), 1), (Prefix('-'), 1)]
    );

    // parenthes
    test!(
        [Val(5), Op('*'), Paren('('), Prefix('-'), Val(2), Paren(')')],
        [(Val(5), 0), (Val(2), 0), (Prefix('-'), 1), (Op('*'), 3)]
    );
    test!(
        [Prefix('-'), Paren('('), Prefix('-'), Val(2), Paren(')')],
        [(Val(2), 0), (Prefix('-'), 1), (Prefix('-'), 1)]
    );
}

fn apply_prefix(c: char, x: i64) -> Option<i64> {
    match c {
        '+' => Some(x),
        '-' => x.checked_neg(),
        '!' => Some(!x),
        'G' => Some((x >= 0) as i64),
        _ => panic!("unknown op: {c:?}"),
    }
}

fn checked_pow(x: i64, y: i64) -> Option<i64> {
    if y < 0 {
        return Some(0); // FIXME
    }
    match (u32::try_from(y), x) {
        (Ok(y), _) => x.checked_pow(y),
        (Err(_), 0 | 1) => Some(x),
        (Err(_), -1) => Some(if y & 0x01 == 0 { 1 } else { -1 }),
        _ => None,
    }
}

fn apply_op(c: char, x: i64, y: i64) -> Option<i64> {
    match c {
        '+' => x.checked_add(y),
        '-' => x.checked_sub(y),
        '#' => x.checked_add(y)?.checked_neg(),
        '~' => x.checked_sub(y)?.checked_neg(),
        '*' => x.checked_mul(y),
        '/' => x.checked_div(y),
        '%' => x.checked_rem(y),
        '&' => Some(x & y),
        '|' => Some(x | y),
        '^' => Some(x ^ y),
        '<' => {
            if y >= 0 {
                Some(x << ((y as usize) & 0x3f))
            } else {
                Some(x >> ((y.wrapping_neg() as usize) & 0x3f))
            }
        }
        '>' => {
            if y >= 0 {
                Some(x >> ((y as usize) & 0x3f))
            } else {
                Some(x << ((y.wrapping_neg() as usize) & 0x3f))
            }
        }
        '@' => checked_pow(x, y),
        _ => panic!("unknown op: {c:?}"),
    }
}

fn is_comm_1(op: char) -> bool {
    matches!(op, '+' | '-' | '#' | '~' | '*' | '&' | '|' | '^')
}

fn is_comm_2(op1: char, op2: char) -> bool {
    // the sign-peeling helpers (peel_sign_from_op etc.) support only additions and subtractions
    is_addsub(op1) && is_addsub(op2)
}

// fn is_comm_3(op1: char, op2: char, op3: char) -> bool {
//     if is_addsub(op1) && is_addsub(op2) && is_addsub(op3) {
//         return true;
//     }
//     is_comm_1(op1) && op1 == op2 && op1 == op3
// }

fn swap_op_hands(op: char) -> char {
    match op {
        '-' => '~',
        '~' => '-',
        _ => op, // '+' => '+',
    }
}

fn fuse_sign2(s1: char, s2: char) -> char {
    match (s1, s2) {
        ('+', '+') => '+',
        ('+', '-') => '-',
        ('-', '+') => '-',
        ('-', '-') => '+',
        _ => panic!("unexpected ops: {s1}, {s2}."),
    }
}

fn fuse_sign3(s1: char, s2: char, s3: char) -> char {
    fuse_sign2(fuse_sign2(s1, s2), s3)
}

fn fuse_sign_op(s: char, op: char) -> char {
    // s(x op y) => x (s,op) y
    match (s, op) {
        ('+', '+') => '+',
        ('+', '-') => '-',
        ('+', '#') => '+',
        ('+', '~') => '-',
        ('-', '+') => '#',
        ('-', '-') => '~',
        ('-', '#') => '+',
        ('-', '~') => '-',
        _ => panic!("unexpected ops: {s}, {op}."),
    }
}

fn fuse_sign2_op(s1: char, s2: char, op: char) -> char {
    // (s1,s2)(x op y) => x (s1,s2,op) y
    fuse_sign_op(fuse_sign2(s1, s2), op)
}

fn peel_sign_from_op(op: char) -> (char, char) {
    // x (s,op) y => s (x op y)
    match op {
        // op => (s, op)
        '+' => ('+', '+'),
        '-' => ('+', '-'),
        '#' => ('-', '+'),
        '~' => ('-', '-'),
        _ => panic!("unexpected ops: {op}."),
    }
}

fn peel_rhs_sign_from_op(op: char) -> (char, char) {
    // x op y => x op s y
    match op {
        // op => (s, op)
        '+' => ('+', '+'),
        '-' => ('-', '+'),
        '#' => ('+', '#'),
        '~' => ('-', '#'),
        _ => panic!("unexpected ops: {op}."),
    }
}

fn gather_sign2(s1: char, op: char, s2: char) -> char {
    // (s1 x) op (s2 y) => s ((s1 x) op (s2 y)) => (s,s1)(x (s1,op,s2), y)
    let (s, op) = peel_sign_from_op(op);
    let s = fuse_sign2(s, s1);
    let op = fuse_sign2(s1, fuse_sign2(op, s2));
    fuse_sign_op(s, op)
}

#[test]
fn test_gather_sign2() {
    assert_eq!(gather_sign2('+', '+', '+'), '+');
    assert_eq!(gather_sign2('+', '-', '+'), '-');
    assert_eq!(gather_sign2('+', '#', '+'), '#');
    assert_eq!(gather_sign2('+', '~', '+'), '~');
    assert_eq!(gather_sign2('+', '+', '-'), '-');
    assert_eq!(gather_sign2('+', '-', '-'), '+');
    assert_eq!(gather_sign2('+', '#', '-'), '~');
    assert_eq!(gather_sign2('+', '~', '-'), '#');
    assert_eq!(gather_sign2('-', '+', '+'), '~');
    assert_eq!(gather_sign2('-', '-', '+'), '#');
    assert_eq!(gather_sign2('-', '#', '+'), '-');
    assert_eq!(gather_sign2('-', '~', '+'), '+');
    assert_eq!(gather_sign2('-', '+', '-'), '#');
    assert_eq!(gather_sign2('-', '-', '-'), '~');
    assert_eq!(gather_sign2('-', '#', '-'), '+');
    assert_eq!(gather_sign2('-', '~', '-'), '-');
}

fn save_and_flip(tokens: &mut [(Token, usize)], slot: usize, token: Token, lhs: usize) -> Option<()> {
    // this function stores token (binary op) at tokens[slot]. before storing the token,
    // it checks the rhs of the op, and flip the sign of the rhs if possible to keep
    // the root op commutative.
    match (tokens[slot - 1], token) {
        ((Val(x), _), Op(op)) if is_addsub(op) => {
            let (s, op) = peel_rhs_sign_from_op(op);
            tokens[slot - 1] = (Val(apply_prefix(s, x)?), 0);
            tokens[slot] = (Op(op), lhs);
        }
        ((Var(id, c), rlhs), Op(op)) if is_addsub(op) => {
            let (s, op) = peel_rhs_sign_from_op(op);
            tokens[slot - 1] = (Var(id, apply_prefix(s, c)?), rlhs);
            tokens[slot] = (Op(op), lhs);
        }
        _ => {
            tokens[slot] = (token, lhs);
        }
    }
    Some(())
}

fn rotate_left(tokens: &mut [(Token, usize)]) -> Option<(bool, usize)> {
    // the tree is first rotated left, as we define the canonical form as
    // (...((k0 * x0 + k1 * x1) + k2 * x2) + ... kn * xn) + c
    let mut rotated = false;

    let root = tokens.len() - 1;
    while let (Op(op1), Op(op2)) = (tokens[root - 1].0, tokens[root].0) {
        if !is_comm_2(op1, op2) {
            break;
        }

        let root = tokens.len() - 1;
        match (tokens[root - 1], tokens[root]) {
            // x + (y - z) => (x + y) - z
            ((Op(op2), rlhs), (Op(op1), lhs)) if is_comm_2(op1, op2) => {
                let zpos = (root - 1) - rlhs + 1;
                tokens[zpos..].rotate_right(1);

                let (s1, op1) = peel_sign_from_op(op1);
                let (s2, op2) = peel_sign_from_op(op2);
                let (op1, op2) = (fuse_sign3(s2, op1, op2), fuse_sign_op(s1, fuse_sign2(s2, op1)));
                save_and_flip(tokens, root - rlhs, Op(op1), lhs - rlhs)?;
                save_and_flip(tokens, root, Op(op2), rlhs)?;

                rotated = true;
            }
            _ => break,
        }
    }
    Some((rotated, root))
}

fn sort_tokens(tokens: &mut [(Token, usize)]) -> Option<(bool, usize)> {
    // swap two nodes x0 and x1 for x1 + x0 and (_ + x1) + x0,
    // into x0 + x1 and (_ + x0) + x1, respectively, toward the canonical form.
    let needs_swap = |x: &Token, y: &Token| -> bool {
        let rank = |t: &Token| -> usize {
            match t {
                Op(x) => *x as usize,
                Var(x, _) => (*x + 1) << 8,
                Prefix(x) => (*x as usize) << 24,
                Val(_) => 0xffffffff,
                _ => 0,
            }
        };
        rank(x) > rank(y) // sort into the increasing order
    };

    let root = tokens.len() - 1;
    if root == 0 {
        return Some((false, root));
    }

    let lhs = root - tokens[root].1;
    match (tokens[lhs], tokens[root - 1].0, tokens[root].0) {
        ((Op(op1), llhs), y, Op(op2)) if is_comm_2(op1, op2) => {
            let (s1, op1) = peel_sign_from_op(op1);
            let (s2, op2) = peel_sign_from_op(op2);
            let (op1, op2) = (fuse_sign2_op(s1, s2, op1), fuse_sign2(s1, op2));

            if needs_swap(&tokens[lhs - 1].0, &y) {
                // (x (s1,op1) y) (s2,op2) z = s2(s1(x op1 y) op2 z) = pf1pf2((x op1 y) (s1,op2) z)
                tokens[lhs - llhs + 1..].rotate_left(llhs);

                save_and_flip(tokens, root - llhs, Op(op2), root - lhs)?;
                save_and_flip(tokens, root, Op(op1), llhs)?;
                return Some((true, root));
            }
            if let ((Var(x, xc), 0), (Var(y, yc), 0)) = (tokens[lhs - 1], tokens[root - 1]) {
                if x == y {
                    // squash the two nodes if they have the same (non-array) variable id
                    tokens[lhs - 1].0 = Var(x, apply_op(op2, xc, yc)?);
                    save_and_flip(tokens, lhs, Op(op1), 2)?;
                    return Some((false, lhs));
                }
            }
        }
        ((x, xlhs), y, Op(op)) if is_comm_1(op) => {
            if needs_swap(&x, &y) {
                // y + x => x + y
                let (xlen, ylen) = (root - (lhs + 1), lhs + 1);
                tokens.rotate_left(ylen);
                tokens[xlen..].rotate_left(1);

                save_and_flip(tokens, root, Op(swap_op_hands(op)), ylen + 1)?;
                return Some((false, root));
            }
            if let ((Var(x, xc), 0), (Var(y, yc), 0)) = ((x, xlhs), tokens[root - 1]) {
                if x == y && is_addsub(op) {
                    // squash the two nodes if they have the same (non-array) variable id
                    tokens[lhs].0 = Var(x, apply_op(op, xc, yc)?);
                    return Some((false, lhs));
                }
            }
        }
        _ => {}
    }
    Some((false, root))
}

fn fold_constants(tokens: &mut [(Token, usize)]) -> Option<usize> {
    // this function folds constant subtree resulting from the leftward rotation and swapping
    let root = tokens.len() - 1;
    if root == 0 {
        if let Var(_, 0) = tokens[root].0 {
            tokens[root] = (Val(0), 0);
        }
        return Some(root);
    }

    let lhs = root - tokens[root].1;
    match (tokens[lhs].0, tokens[root - 1].0, tokens[root].0) {
        // 2 + 3 => 5 (leaf)
        (Val(x), Val(y), Op(op)) => {
            tokens[lhs].0 = Val(apply_op(op, x, y)?);
            Some(lhs)
        }
        // x 2 * => x(2)
        (Var(id, c), Val(x), Op('*')) => {
            tokens[lhs].0 = Var(id, c.checked_mul(x)?);
            Some(lhs)
        }
        // (x + 2) + 3 => x + 5
        (Op(op1), Val(y), Op(op2)) if is_comm_2(op1, op2) => {
            if let Val(x) = tokens[lhs - 1].0 {
                let (s1, op1) = peel_sign_from_op(op1);
                let (s2, op2) = peel_sign_from_op(op2);
                let (op1, op2) = (fuse_sign_op(fuse_sign2(s1, s2), op1), fuse_sign3(s1, op1, op2));

                tokens[lhs - 1].0 = Val(apply_op(op2, x, y)?);
                save_and_flip(tokens, lhs, Op(op1), 2)?;
                Some(lhs)
            } else {
                Some(root)
            }
        }
        _ => Some(root),
    }
}

fn subtree_start(tokens: &[(Token, usize)]) -> usize {
    // returns the index of the first (leftmost) token of the subtree rooted at the last token
    let root = tokens.len() - 1;
    match tokens[root] {
        (_, 0) => root,
        (_, lhs) => subtree_start(&tokens[..root - lhs + 1]),
    }
}

fn remove_identity(tokens: &mut [(Token, usize)]) -> Option<usize> {
    // after sorting and constant folding, this function removes op-and-constant-rhs pair
    // that doesn't change the value of lhs.
    let is_id = |op: char, x: i64| -> bool {
        match op {
            '+' | '-' | '|' => x == 0,
            '*' | '/' => x == 1,
            '&' => x == -1,
            _ => false,
        }
    };

    let root = tokens.len() - 1;
    if root == 0 {
        return Some(root);
    }

    let lhs = root - tokens[root].1;
    match (tokens[lhs], tokens[root - 1].0, tokens[root].0) {
        // x + 0, x - 0, x & 0xff..ff, x | 0, x * 1, x / 1 -> x
        (_, Val(x), Op(op)) if is_id(op, x) => Some(lhs),
        (_, Var(_, 0), Op(op)) if is_id(op, 0) => Some(lhs),
        ((Op(op1), llhs), Val(0) | Var(_, 0), Op('#' | '~')) if is_addsub(op1) => {
            save_and_flip(tokens, lhs, Op(fuse_sign_op('-', op1)), llhs)?;
            Some(lhs)
        }
        ((Var(id, c), _), Val(0), Op('#' | '~')) => {
            tokens[lhs].0 = Var(id, apply_prefix('-', c)?);
            Some(lhs)
        }
        ((Var(_, 0), _), x @ (Val(_) | Var(_, _)), Op(op)) if is_addsub(op) => {
            // this arm applies to lhs, the special case for the leftmost subtree.
            // both lhs and rhs may be array variables with index subtrees; replace
            // the whole lhs subtree with the rhs subtree.
            let (s, op) = peel_sign_from_op(op);
            let op = fuse_sign2(s, op);
            let start = subtree_start(&tokens[..lhs + 1]);
            tokens.copy_within(lhs + 1..root, start);
            let root = start + (root - lhs - 2);
            tokens[root].0 = match x {
                Val(x) => Val(apply_prefix(op, x)?),
                Var(id, c) => Var(id, apply_prefix(op, c)?),
                _ => unreachable!(),
            };
            Some(root)
        }
        _ => Some(root),
    }
}

fn sort_and_squash_tokens(tokens: &mut [(Token, usize)]) -> Option<usize> {
    // this function sorts (prefix-removed and sorted) children of the root node.
    // if the sorting operation may break the canonicality of the children, it
    // calls `sort_and_squash_tokens` again on the children.
    let root = tokens.len() - 1;
    if root == 0 {
        return Some(0);
    }

    // first rotate tree into, (...((a + b) + c) ...) + z, the leftmost-leaned form
    let (needs_re_sorting, root) = rotate_left(&mut tokens[..root + 1])?;

    let root = if needs_re_sorting {
        // sort the left child again (this is the insertion sort)
        let lhs = root - tokens[root].1;
        let gap = lhs - sort_and_squash_tokens(&mut tokens[..lhs + 1])?;
        tokens.copy_within(lhs + 1..root + 1, (lhs + 1) - gap);
        root - gap
    } else {
        root
    };

    // sort the node itself
    let (needs_re_sorting, root) = sort_tokens(&mut tokens[..root + 1])?;

    let root = if needs_re_sorting {
        // sort the left child again (this is the insertion sort)
        let lhs = root - tokens[root].1;
        let gap = lhs - sort_and_squash_tokens(&mut tokens[..lhs + 1])?;
        tokens.copy_within(lhs + 1..root + 1, (lhs + 1) - gap);
        root - gap
    } else {
        root
    };

    // finally clean up the nodes (this won't break the canonicality of the children)
    let root = fold_constants(&mut tokens[..root + 1])?;
    remove_identity(&mut tokens[..root + 1])
}

fn remove_prefix_unary(tokens: &mut [(Token, usize)]) -> Option<usize> {
    let root = tokens.len() - 1;
    let lhs = root - tokens[root].1;

    match (tokens[lhs], tokens[root].0) {
        ((Prefix(s1), llhs), Prefix(s2)) => {
            if s1 == s2 {
                // x ! ! => x
                remove_prefix_unary(&mut tokens[..lhs - llhs + 1])
            } else if is_addsub(s1) && is_addsub(s2) {
                tokens[lhs] = (Prefix(fuse_sign2(s1, s2)), 1);
                remove_prefix_unary(&mut tokens[..lhs + 1])
            } else {
                let lhs = remove_prefix_unary(&mut tokens[..lhs + 1])?;
                tokens[lhs + 1] = (Prefix(s2), 1);
                Some(lhs + 1)
            }
        }
        ((Val(x), _), Prefix(s)) => {
            tokens[lhs].0 = Val(apply_prefix(s, x)?);
            Some(lhs)
        }
        ((Var(id, c), _), Prefix(s)) if is_addsub(s) => {
            tokens[lhs].0 = Var(id, apply_prefix(s, c)?);
            Some(lhs)
        }
        ((Op(op), llhs), Prefix(s)) if is_comm_2(op, s) => {
            save_and_flip(tokens, lhs, Op(fuse_sign_op(s, op)), llhs)?;
            Some(lhs)
        }
        _ => Some(root),
    }
}

fn simplify_down_unary(tokens: &mut [(Token, usize)]) -> Option<usize> {
    let root = remove_prefix_unary(tokens)?;
    if root == 0 {
        return Some(0);
    }

    match tokens[root].0 {
        VarArr(id) => {
            let root = simplify_rpn(&mut tokens[..root])? + 1;
            tokens[root] = (Var(id, 1), 1); // we use Var as well for array variables to make eval impl simpler
            Some(root)
        }
        Prefix(op) => {
            let root = simplify_rpn(&mut tokens[..root])? + 1;
            tokens[root] = (Prefix(op), 1);
            remove_prefix_unary(&mut tokens[..root + 1])
        }
        _ => simplify_rpn(&mut tokens[..root + 1]),
    }
}

fn remove_prefix_binary(tokens: &mut [(Token, usize)]) -> Option<usize> {
    let root = tokens.len() - 1;
    let lhs = root - tokens[root].1;

    match (tokens[lhs], tokens[root - 1].0, tokens[root].0) {
        (x, y, Op(op)) if is_addsub(op) => {
            let (s1, lhs, root) = match x {
                (Prefix(s1), llhs) => {
                    tokens[lhs - llhs + 1..].rotate_left(llhs);
                    (s1, lhs - llhs, root - llhs)
                }
                _ => ('+', lhs, root),
            };
            let (s2, root) = match y {
                Prefix(s2) => (s2, root - 1),
                _ => ('+', root),
            };
            save_and_flip(tokens, root, Op(gather_sign2(s1, op, s2)), root - lhs)?;
            Some(root)
        }
        _ => Some(root),
    }
}

fn simplify_down_binary(tokens: &mut [(Token, usize)]) -> Option<usize> {
    let root = tokens.len() - 1;
    let lhs = root - tokens[root].1;
    let op = tokens[root].0;

    let gap = (lhs + 1) - (simplify_rpn(&mut tokens[..lhs + 1])? + 1);
    let root = (lhs + 1) + (simplify_rpn(&mut tokens[lhs + 1..root])? + 1);
    tokens.copy_within(lhs + 1..root, (lhs + 1) - gap);

    let (lhs, root) = (root - lhs, root - gap);
    tokens[root] = (op, lhs);

    remove_prefix_binary(&mut tokens[..root + 1])
}

fn simplify_rpn(tokens: &mut [(Token, usize)]) -> Option<usize> {
    // this function is the entry point for the simplification operation.
    // the operation consists of the two steps:
    //
    // * traverses the tree downward and prunes the prefixes
    // * swaps the nodes along the way to the root to make the tree sorted
    //   * and removes meaningless ops and vals if possible
    //
    if tokens.is_empty() {
        return None;
    }

    let root = tokens.len() - 1;
    if root == 0 {
        return Some(0); // no optimizable pattern for len < 2
    }

    // move '-' / '+' prefices downward
    let root = match tokens[root].0 {
        Prefix(_) | VarArr(_) => simplify_down_unary(tokens)?,
        Op(_) => simplify_down_binary(tokens)?,
        _ => root,
    };
    if root == 0 {
        return Some(root);
    }

    // go upward, sorting and squashing values and variables
    sort_and_squash_tokens(&mut tokens[..root + 1])
}

fn is_flippable(tokens: &[(Token, usize)]) -> bool {
    let root = tokens.len() - 1;
    match tokens[root] {
        (Prefix('+' | '-') | Val(_) | Var(_, _), _) => true,
        (Op(op), lhs) if is_addsub(op) => is_flippable(&tokens[..root - lhs + 1]) && is_flippable(&tokens[root - lhs + 1..root]),
        _ => false,
    }
}

fn flip_leaf_signs(tokens: &mut [(Token, usize)]) -> Option<()> {
    let root = tokens.len() - 1;
    match tokens[root] {
        (Val(x), lhs) => tokens[root] = (Val(apply_prefix('-', x)?), lhs),
        (Prefix(s), lhs) => tokens[root] = (Prefix(fuse_sign2('-', s)), lhs),
        (Var(id, c), lhs) => tokens[root] = (Var(id, apply_prefix('-', c)?), lhs),
        (Op(op), lhs) if is_addsub(op) => {
            flip_leaf_signs(&mut tokens[..root - lhs + 1])?;
            flip_leaf_signs(&mut tokens[root - lhs + 1..root])?;
        }
        _ => panic!("unexpected token: {:?}", tokens[root]),
    }
    Some(())
}

fn canonize_signs(tokens: &mut [(Token, usize)]) -> Option<()> {
    let root = tokens.len() - 1;
    if root == 0 {
        return Some(());
    }

    // this function flips the sign of the prefix-fused addition ('#') and subtraction ('~')
    match tokens[root] {
        (Op(op @ ('#' | '~')), lhs) if is_flippable(tokens) => {
            flip_leaf_signs(tokens)?;
            tokens[root] = (Op(peel_sign_from_op(op).1), lhs);
        }
        _ => {}
    }
    match tokens[root] {
        // the root node is not an addition / subtraction. recur to the children
        // to find flippable subtree(s)
        (Prefix(_) | Var(_, _), 1) => {
            canonize_signs(&mut tokens[..root])?;
        }
        (Op(_), lhs) => {
            canonize_signs(&mut tokens[..root - lhs + 1])?;
            canonize_signs(&mut tokens[root - lhs + 1..root])?;
        }
        _ => {}
    }
    Some(())
}

fn canonize_rpn(tokens: &mut [(Token, usize)]) -> Option<usize> {
    let len = simplify_rpn(tokens)? + 1;
    canonize_signs(&mut tokens[..len])?;
    Some(len)
}

#[test]
fn test_simplify_rpn() {
    macro_rules! test {
        ( $input: expr, $expected: expr ) => {{
            let vars: HashMap<&[u8], VarAttr> = [
                (b"x".as_slice(), VarAttr { is_array: false, id: 0 }),
                (b"y".as_slice(), VarAttr { is_array: false, id: 1 }),
                (b"z".as_slice(), VarAttr { is_array: false, id: 2 }),
                (b"a".as_slice(), VarAttr { is_array: true, id: 3 }),
                (b"b".as_slice(), VarAttr { is_array: true, id: 4 }),
                (b"c".as_slice(), VarAttr { is_array: true, id: 5 }),
                (b"s".as_slice(), VarAttr { is_array: false, id: 6 }),
                (b"t".as_slice(), VarAttr { is_array: false, id: 7 }),
                (b"u".as_slice(), VarAttr { is_array: false, id: 8 }),
            ]
            .into_iter()
            .collect();

            let mut x = tokenize($input, Some(&vars)).unwrap();
            mark_prefices(&mut x).unwrap();
            let mut x = sort_into_rpn(&x).unwrap();

            let len = canonize_rpn(&mut x).unwrap();
            x.truncate(len);

            let vars_rev: HashMap<usize, &[u8]> = vars.iter().map(|(&x, y)| (y.id, x)).collect();
            let mut s = String::new();
            to_string(&x, &vars_rev, &mut s);

            assert_eq!(&s, $expected);
        }};
    }

    test!("1", "1");
    test!("!1", "-2");
    test!("-(1)", "-1");
    test!("-(-(1))", "1");
    test!("-(-(-(1)))", "-1");
    test!("1 - 3", "-2");
    test!("x - 0", "x");
    test!("x & -1", "x");
    test!("x - x", "0");
    // test!("x / x", "1");
    test!("x - x", "0");
    test!("x - y", "(x + -1 * y)");
    test!("-(-x)", "x");
    test!("!(!x)", "x");
    test!("+(-x)", "-1 * x");
    test!("!(-x)", "!(-1 * x)");
    test!("2 + x", "(x + 2)");
    test!("2 * x", "2 * x"); // coef
    test!("2 & x", "(x & 2)");
    test!("2 - x", "(-1 * x + 2)");
    test!("2 / x", "(2 / x)");
    test!("x - 0", "x");
    test!("0 + x", "x");
    test!("0 - x", "-1 * x");
    test!("-1 & x", "x");
    test!("0 | x", "x");
    test!("-x + 2", "(-1 * x + 2)");
    test!("-x - 2", "(-1 * x + -2)");
    test!("-x + -2", "(-1 * x + -2)");
    test!("2 + -x", "(-1 * x + 2)");
    test!("-2 + -x", "(-1 * x + -2)");
    test!("-x + y", "(-1 * x + y)");
    test!("x + -y", "(x + -1 * y)");
    test!("(x + 2) + 5", "(x + 7)");
    test!("(x - 2) + 5", "(x + 3)");
    test!("(x + 2) - 5", "(x + -3)");
    test!("(x - 2) - 5", "(x + -7)");
    test!("5 - (x + 2)", "(-1 * x + 3)");
    test!("5 - (-x + 2)", "(x + 3)");
    test!("5 - (2 - x)", "(x + 3)");
    test!("x + (y + 2)", "((x + y) + 2)");
    test!("-y - (x + 2)", "((-1 * x + -1 * y) + -2)");
    test!("(x + 2) - y", "((x + -1 * y) + 2)");
    test!("(y + 2) - x", "((-1 * x + y) + 2)");
    test!("(x + y) - y", "x");
    test!("(x + y) - y - x", "0");
    test!("(x + 2) + (y + 5)", "((x + y) + 7)");
    test!("(x + 2) + (5 + y)", "((x + y) + 7)");
    test!("x + (2 + 5) + y", "((x + y) + 7)");
    test!("2 + (y + 5) + x", "((x + y) + 7)");
    test!("(x + 2) - (y + 5)", "((x + -1 * y) + -3)");
    test!("(x + 2) - (y - 5)", "((x + -1 * y) + 7)");
    test!("(x + 2) - (-y + 5)", "((x + y) + -3)");
    test!("((2 + x) + (x + 3)) + 4", "(2 * x + 9)");
    test!("((2 + x) + 4) + (x + 3)", "(2 * x + 9)");
    test!("3 + (x + ((2 + x) + 4))", "(2 * x + 9)");
    test!("((2 + x) - (x + 3)) - 4", "-5");
    test!("((2 + x) - 4) - (x + 3)", "-5");
    test!("3 + (x - ((2 + x) + 4))", "-3");
    test!("x + (y + 2) - 4 * x + -3 * y", "((-3 * x + -2 * y) + 2)");

    test!("4 >= 0", "1");
    test!("-4 >= 0", "0");
    test!("4 < 0", "0");
    test!("x >= 0", "G(x)");
    test!("x > 0", "G((x + -1))");
    test!("x <= 0", "G(-1 * x)");
    test!("x < 0", "G((-1 * x + -1))");
    test!("x + 4 < 0", "G((-1 * x + -5))");
    test!("-(y - x) < -4", "G(((-1 * x + y) + -5))");
    test!("x <= -x + (x + x) - (-x)", "G(x)");

    test!("a[0]", "a[0]");
    test!("a[1]", "a[1]");
    test!("2 * a[1]", "2 * a[1]");
    test!("a[1] * 2", "2 * a[1]");
    test!("2 + a[1]", "(a[1] + 2)");
    test!("2 + a[1] * 3", "(3 * a[1] + 2)");
    test!("0xff & b[15]", "(b[15] & 255)");
    test!("0xff & b[15] * 2", "(2 * b[15] & 255)");
    test!("b[15] & 0xff", "(b[15] & 255)");
    test!("b[15] * 2 & 0xff", "(2 * b[15] & 255)");
    test!("(b[15] * 2) & 0xff", "(2 * b[15] & 255)");
    test!("b[15] * (2 & 0xff)", "2 * b[15]");

    test!("a[1] * b[2]", "(a[1] * b[2])");
    // test!("a[1] * b[2] * c[3]", "a[1] * b[2] * c[3]");
}

fn eval_rpn<F>(tokens: &[(Token, usize)], get: F) -> Result<i64>
where
    F: FnMut(usize, i64) -> i64,
{
    let starved = "stack starved in evaluating expression (internal error)";
    let arith = "division by zero or arithmetic overflow in evaluating expression";

    let mut get = get;
    let mut stack = Vec::new();
    for &token in tokens {
        match token {
            (Val(val), _) => {
                stack.push(val);
            }
            (Prefix(op), _) => {
                let x = stack.last_mut().context(starved)?;
                *x = apply_prefix(op, *x).context(arith)?;
            }
            (Op(op), _) => {
                let y = stack.pop().context(starved)?;
                let x = stack.last_mut().context(starved)?;
                *x = apply_op(op, *x, y).context(arith)?;
            }
            (Var(id, c), lhs) => {
                if lhs == 0 {
                    stack.push(c.checked_mul(get(id, 0)).context(arith)?);
                } else {
                    let x = stack.last_mut().context(starved)?;
                    *x = c.checked_mul(get(id, *x)).context(arith)?;
                }
            }
            _ => {
                return Err(anyhow!("unexpected token: {:?}", token));
            }
        }
    }

    if stack.is_empty() {
        return Err(anyhow!(starved));
    }

    assert!(stack.len() == 1);
    let result = stack.pop().context(starved)?;
    Ok(result)
}

#[cfg(test)]
fn to_string(tokens: &[(Token, usize)], vars: &HashMap<usize, &[u8]>, v: &mut String) {
    let root = tokens.len() - 1;

    macro_rules! paren {
        ( $inner: stmt ) => {
            v.push('(');
            $inner
            v.push(')');
        };
    }
    macro_rules! bracket {
        ( $inner: stmt ) => {
            v.push('[');
            $inner
            v.push(']');
        };
    }
    macro_rules! op {
        ( $x: expr ) => {
            v.push(' ');
            v.push($x);
            v.push(' ');
        };
    }

    match tokens[root] {
        (Val(val), _) => {
            v.push_str(&val.to_string());
        }
        (Prefix(op), lhs) => {
            v.push(op);
            paren!({
                to_string(&tokens[..root - lhs + 1], vars, v);
            });
        }
        (Op(op), lhs) => {
            let (s, op) = if is_addsub(op) { peel_sign_from_op(op) } else { ('+', op) };
            if s != '+' {
                v.push(s);
            }
            paren!({
                to_string(&tokens[..root - lhs + 1], vars, v);
                op!(op);
                to_string(&tokens[root - lhs + 1..root], vars, v);
            });
        }
        (Var(id, c), lhs) => {
            if c != 1 {
                v.push_str(&c.to_string());
                op!('*');
            }

            // FIXME: this never be None
            if let Some(var) = vars.get(&id) {
                v.push_str(std::str::from_utf8(var).unwrap());
            }

            if lhs != 0 {
                bracket!({
                    to_string(&tokens[..root - lhs + 1], vars, v);
                });
            }
        }
        _ => {}
    }
}

// public API
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rpn {
    rpn: Vec<(Token, usize)>,
}

impl Rpn {
    pub fn new(input: &str, vars: Option<&HashMap<&[u8], VarAttr>>) -> Result<Self> {
        let input = input.trim();
        if input.is_empty() {
            return Err(anyhow!("empty input expression"));
        }

        let mut tokens = tokenize(input, vars)?;
        mark_prefices(&mut tokens).with_context(|| format!("invalid token order found in {input:?}"))?;

        let mut rpn = sort_into_rpn(&tokens).with_context(|| format!("parenthes not balanced in {input:?}"))?;

        let len = canonize_rpn(&mut rpn).with_context(|| format!("division by zero or arithmetic overflow in simplifying {input:?}"))?;
        rpn.truncate(len);

        Ok(Rpn { rpn })
    }

    pub fn tokens(&self) -> Vec<Token> {
        self.rpn.iter().map(|x| x.0).collect::<Vec<_>>()
    }

    pub fn evaluate<F>(&self, get: F) -> Result<i64>
    where
        F: FnMut(usize, i64) -> i64,
    {
        eval_rpn(&self.rpn, get)
    }
}

#[test]
fn test_parse_vals() {
    macro_rules! test {
        ( $input: expr, $vars: expr ) => {{
            let vars: HashMap<&[u8], VarAttr> = $vars.iter().map(|(x, y)| (x.as_slice(), *y)).collect();
            let rpn = Rpn::new(&$input, Some(&vars));
            assert!(rpn.is_ok());
        }};
    }

    test!("0", &[(b"x", VarAttr { is_array: false, id: 0 })]);
    test!("x", &[(b"x", VarAttr { is_array: false, id: 0 })]);
    test!("x + x + x", &[(b"x", VarAttr { is_array: false, id: 0 })]);
    test!("xyz", &[(b"xyz", VarAttr { is_array: false, id: 0 })]);

    test!("x[0]", &[(b"x", VarAttr { is_array: true, id: 0 })]);
    test!("x[1 + 3 * 2]", &[(b"x", VarAttr { is_array: true, id: 0 })]);
    test!("x[2 * x[2] + 2]", &[(b"x", VarAttr { is_array: true, id: 0 })]);
    test!("4 * (x[(3 - 5) * 4] + 3)", &[(b"x", VarAttr { is_array: true, id: 0 })]);
    test!("5 + ((x[11] & 0xff) << 4)", &[(b"x", VarAttr { is_array: true, id: 0 })]);
}

pub fn parse_int(input: &str) -> Result<i64> {
    let rpn = Rpn::new(input, None)?;
    rpn.evaluate(|_, _| 0)
}

#[test]
fn test_parse_int() {
    // TODO: check what kind of error being reported
    assert!(parse_int("").is_err());
    assert_eq!(parse_int("0").unwrap(), 0);
    assert_eq!(parse_int("+0").unwrap(), 0);
    assert_eq!(parse_int("-0").unwrap(), 0);
    assert_eq!(parse_int("!2").unwrap(), -3);
    assert_eq!(parse_int("~3").unwrap(), -4);

    assert_eq!(parse_int("0_000").unwrap(), 0);
    assert_eq!(parse_int("1_234").unwrap(), 1234);
    assert_eq!(parse_int("1_2_3_4").unwrap(), 1234);
    assert!(parse_int("123_4_").is_err());
    assert!(parse_int("_123_4").is_err());
    assert!(parse_int("123__4").is_err());

    assert!(parse_int("0b").is_err());
    assert!(parse_int("0B").is_err());
    assert!(parse_int("0x").is_err());
    assert_eq!(parse_int("0b0").unwrap(), 0);
    assert_eq!(parse_int("0b10").unwrap(), 2);
    assert!(parse_int("0b12").is_err());
    assert_eq!(parse_int("0d123").unwrap(), 123);
    assert!(parse_int("0d123a").is_err());
    assert_eq!(parse_int("0xabcdef").unwrap(), 0xabcdef);
    assert_eq!(parse_int("0xFEDCBA").unwrap(), 0xFEDCBA);

    assert_eq!(parse_int("1k").unwrap(), 1000);
    assert_eq!(parse_int("1K").unwrap(), 1000);
    assert_eq!(parse_int("1ki").unwrap(), 1024);
    assert_eq!(parse_int("1Ki").unwrap(), 1024);

    assert_eq!(parse_int("1Mi").unwrap(), 1024 * 1024);
    assert_eq!(parse_int("1g").unwrap(), 1000 * 1000 * 1000);
    assert_eq!(parse_int("4ki").unwrap(), 4096);
    assert_eq!(parse_int("-3k").unwrap(), -3000);

    assert_eq!(parse_int("1T").unwrap(), 1000i64.pow(4));
    assert_eq!(parse_int("1Ti").unwrap(), 1i64 << 40);
    assert_eq!(parse_int("1E").unwrap(), 1000i64.pow(6));
    assert_eq!(parse_int("1e").unwrap(), 1000i64.pow(6));
    assert_eq!(parse_int("2Ei").unwrap(), 2i64 << 60);
    assert_eq!(parse_int("2ei").unwrap(), 2i64 << 60);
    assert_eq!(parse_int("0d1E").unwrap(), 1000i64.pow(6));
    assert_eq!(parse_int("01E").unwrap(), 1000i64.pow(6));
    assert_eq!(parse_int("0b1Ei").unwrap(), 1i64 << 60);
    assert_eq!(parse_int("1E + 1").unwrap(), 1000i64.pow(6) + 1);
    assert_eq!(parse_int("0xE").unwrap(), 0xe);
    assert_eq!(parse_int("0x1e").unwrap(), 0x1e);
    assert_eq!(parse_int("0x1E").unwrap(), 0x1e);
    assert_eq!(parse_int("0xEk").unwrap(), 0xe * 1000);
    assert!(parse_int("1a").is_err());
    assert!(parse_int("1f").is_err());
    assert!(parse_int("0b1a").is_err());

    assert_eq!(parse_int("0+1").unwrap(), 1);
    assert_eq!(parse_int("4 - 3").unwrap(), 1);
    assert_eq!(parse_int("2 * 5").unwrap(), 10);
    assert_eq!(parse_int("4-1+2").unwrap(), 5);
    assert_eq!(parse_int("4- 1 +2").unwrap(), 5);
    assert_eq!(parse_int("4 -1+ 2").unwrap(), 5);
    assert_eq!(parse_int("4 -1+2").unwrap(), 5);
    assert_eq!(parse_int("4-1+   2").unwrap(), 5);

    assert_eq!(parse_int("(4 - 1)").unwrap(), 3);
    assert_eq!(parse_int("2 * (4 - 1)").unwrap(), 6);
    assert_eq!(parse_int("(4 - 1) * 2").unwrap(), 6);
    assert_eq!(parse_int("-(4 - 1) * 2").unwrap(), -6);
    assert_eq!(parse_int("-(4 - (1 + 2)) * 2").unwrap(), -2);
    assert_eq!(parse_int("-(4 - ((1 + 2))) * 2").unwrap(), -2);

    assert!(parse_int("(*4 - 1) * 2").is_err());
    assert!(parse_int("(4 - 1+) * 2").is_err());
    assert!(parse_int("(4 -* 1) * 2").is_err());
    assert!(parse_int("(4 - 1 * 2").is_err());
    assert!(parse_int("4 - 1) * 2").is_err());
    assert!(parse_int("(4 - 1)) * 2").is_err());

    assert_eq!(parse_int("4+-2").unwrap(), 2);
    assert_eq!(parse_int("4+ -2").unwrap(), 2);
    assert_eq!(parse_int("4 +-2").unwrap(), 2);
    assert_eq!(parse_int("4+- 2").unwrap(), 2);
    assert_eq!(parse_int("4 + -2").unwrap(), 2);
    assert_eq!(parse_int("15 & !2").unwrap(), 13);

    assert_eq!(parse_int("15 << 0").unwrap(), 15);
    assert_eq!(parse_int("15 >> 0").unwrap(), 15);
    assert_eq!(parse_int("15 << 2").unwrap(), 60);
    assert_eq!(parse_int("15 >> 2").unwrap(), 3);
    assert_eq!(parse_int("15 << -2").unwrap(), 3);
    assert_eq!(parse_int("15 >> -2").unwrap(), 60);
    assert_eq!(parse_int("15 <<-2").unwrap(), 3);
    assert_eq!(parse_int("15 >>-2").unwrap(), 60);

    assert_eq!(parse_int("3 * 4 - 1").unwrap(), 11);
    assert_eq!(parse_int("4 - 1 * 5").unwrap(), -1);

    assert_eq!(parse_int("3 << 2 - 1").unwrap(), 6);
    assert_eq!(parse_int("3 - 2 << 1").unwrap(), 2);

    assert_eq!(parse_int("4 - 2 @ 3").unwrap(), 8);
    assert_eq!(parse_int("3 @ 2 - 1").unwrap(), 3);
    assert_eq!(parse_int("2 @ 3 @ 2").unwrap(), 512);

    assert_eq!(parse_int("3 @ (0 - 2)").unwrap(), 0);
    assert_eq!(parse_int("3@-2").unwrap(), 0);
    assert_eq!(parse_int("-12@2").unwrap(), -144);
    assert_eq!(parse_int("(-12)@2").unwrap(), 144);

    assert!(parse_int("1!2").is_err());
    assert!(parse_int("1 ! 2").is_err());
    assert!(parse_int("5~2").is_err());
    assert!(parse_int("5 ~ 2").is_err());
    assert_eq!(parse_int("5 + ~2").unwrap(), 2);
    assert_eq!(parse_int("5 - !2").unwrap(), 8);

    assert!(parse_int("1 / 0").is_err());
    assert!(parse_int("1 % 0").is_err());
    assert!(parse_int("1 / (2 - 2)").is_err());
    assert!(parse_int("(-9223372036854775807 - 1) / -1").is_err());
    assert!(parse_int("(-9223372036854775807 - 1) % -1").is_err());
    assert!(parse_int("-(-9223372036854775807 - 1)").is_err());
    assert!(parse_int("9223372036854775807 + 1").is_err());
    assert!(parse_int("-9223372036854775807 - 2").is_err());
    assert!(parse_int("4611686018427387904 * 2").is_err());
    assert!(parse_int("2 @ 64").is_err());
    assert!(parse_int("2 @ 4294967296").is_err());
    assert!(parse_int("2 @ 4294967297").is_err());
    assert_eq!(parse_int("2 @ 62").unwrap(), 1 << 62);
    assert_eq!(parse_int("1 @ 4294967296").unwrap(), 1);
    assert_eq!(parse_int("0 @ 4294967296").unwrap(), 0);
    assert_eq!(parse_int("-1 @ 4294967297").unwrap(), -1);
    assert_eq!(parse_int("(-1) @ 4294967297").unwrap(), -1);
    assert_eq!(parse_int("(-1) @ 4294967296").unwrap(), 1);
    assert_eq!(parse_int("9223372036854775807").unwrap(), i64::MAX);
    assert_eq!(parse_int("-9223372036854775807 - 1").unwrap(), i64::MIN);
    assert_eq!(parse_int("1 << -9223372036854775807 - 1").unwrap(), 1);

    assert!(parse_int("9223372036854775808").is_err());
    assert!(parse_int("100000000000000000000").is_err());
    assert!(parse_int("0x8000000000000000").is_err());
    assert!(parse_int("10000Ei").is_err());
    assert!(parse_int("9223372036854775807k").is_err());
    assert_eq!(parse_int("0x000000000000000000000000000000001").unwrap(), 1);
    assert_eq!(parse_int("0x7fff_ffff_ffff_ffff").unwrap(), i64::MAX);
    assert_eq!(
        parse_int("0b0000000000000000000000000000000000000000000000000000000000000000000001").unwrap(),
        1
    );
    assert!(parse_int("0x_0000000000000000000000000000000000000000000000000000000000000000001").is_err());
    assert!(parse_int("0x0000000000000000000000000000000000000000000000000000000000000000001_").is_err());
    assert!(parse_int("0x00000000000000000000000000000000000000000000000000000000000000000__1").is_err());

    assert_eq!(parse_int("1 | 2 & 0").unwrap(), 1);
    assert_eq!(parse_int("2 & 0 | 1").unwrap(), 1);
    assert_eq!(parse_int("1 ^ 3 & 1").unwrap(), 0);
    assert_eq!(parse_int("3 & 1 ^ 1").unwrap(), 0);
    assert_eq!(parse_int("1 | 3 ^ 2").unwrap(), 1);
    assert_eq!(parse_int("3 ^ 2 | 1").unwrap(), 1);
    assert_eq!(parse_int("6 & 3 & 1").unwrap(), 0);
    assert_eq!(parse_int("1 | 2 | 4").unwrap(), 7);
    assert_eq!(parse_int("1 ^ 3 ^ 7").unwrap(), 5);
    assert_eq!(parse_int("1 + 2 & 3").unwrap(), 3);
    assert_eq!(parse_int("3 & 1 + 2").unwrap(), 3);
    assert_eq!(parse_int("1 << 2 | 1").unwrap(), 5);
    assert_eq!(parse_int("6 & 4 > 3").unwrap(), 0);
    assert_eq!(parse_int("4 > 3 | 2").unwrap(), 3);

    assert!(parse_int("4 : 3").is_err());
    assert!(parse_int("4 + 3;").is_err());
    assert!(parse_int("4 - `3").is_err());
    assert!(parse_int("4,3").is_err());
}

#[test]
fn test_eval_rpn_error() {
    let vars: HashMap<&[u8], VarAttr> = [
        (b"x".as_slice(), VarAttr { is_array: false, id: 0 }),
        (b"b".as_slice(), VarAttr { is_array: true, id: 1 }),
    ]
    .into_iter()
    .collect();
    let get = |id: usize, i: i64| match id {
        0 => i64::MAX,
        _ => [0, 5, -1][i as usize],
    };

    macro_rules! test {
        ( $input: expr ) => {{
            let rpn = Rpn::new($input, Some(&vars)).unwrap();
            assert!(rpn.evaluate(get).is_err(), "{}", $input);
        }};
    }

    test!("b[1] / b[0]");
    test!("b[1] % b[0]");
    test!("(-x - 1) / b[2]");
    test!("x + 1");
    test!("x * 2");
    test!("2 * x");
    test!("x @ 2");
    test!("-x - 2");
    test!("2 @ (x - 1)");

    let rpn = Rpn::new("b[0] / b[1]", Some(&vars)).unwrap();
    assert_eq!(rpn.evaluate(get).unwrap(), 0);
}

pub fn parse_usize(s: &str) -> Result<usize> {
    let val = parse_int(s);
    if let Err(e) = val {
        return Err(anyhow!("failed to evaluate {:?} as an integer: {:?}.", s, e));
    }

    let val = val.unwrap();
    let converted = val.try_into();
    if converted.is_err() {
        return Err(anyhow!("negative value is not allowed for this option ({:?} gave {:?}).", s, val));
    }
    Ok(converted.unwrap())
}

#[test]
fn test_parse_usize() {
    assert!(parse_usize("").is_err());
    assert_eq!(parse_usize("0").unwrap(), 0);
    assert_eq!(parse_usize("100000").unwrap(), 100000);
    assert_eq!(parse_usize("4Gi").unwrap(), 1usize << 32);
    assert_eq!(parse_usize("-0").unwrap(), 0);
    assert!(parse_usize("-1").is_err());
}

#[allow(dead_code)]
pub fn parse_isize(s: &str) -> Result<isize> {
    let val = parse_int(s);
    if let Err(e) = val {
        return Err(anyhow!("failed to evaluate {:?} as an integer: {:?}", s, e));
    }

    let val = val.unwrap().try_into();
    if val.is_err() {
        return Err(anyhow!("failed to interpret {:?} as a signed integer.", s));
    }
    Ok(val.unwrap())
}

#[test]
fn test_parse_isize() {
    assert!(parse_isize("").is_err());
    assert_eq!(parse_isize("0").unwrap(), 0);
    assert_eq!(parse_isize("100000").unwrap(), 100000);
    assert_eq!(parse_isize("4Gi").unwrap(), 1isize << 32);

    assert_eq!(parse_isize("-0").unwrap(), 0);
    assert_eq!(parse_isize("-1").unwrap(), -1);
    assert_eq!(parse_isize("-4Gi").unwrap(), -1isize << 32);
}

pub fn parse_delimited(s: &str, delim: &str) -> Result<Vec<Option<i64>>> {
    let mut v = Vec::new();
    for x in s.split(delim) {
        if x.is_empty() {
            v.push(None);
            continue;
        }

        let val = parse_int(x);
        if let Err(e) = val {
            return Err(anyhow!("failed to parse {:?} at {:?}: {:?}", s, x, e));
        }
        v.push(val.ok());
    }
    Ok(v)
}

#[test]
fn test_parse_delimited() {
    assert_eq!(parse_delimited("", ",").unwrap(), vec![None]);
    assert_eq!(parse_delimited(",", ",").unwrap(), vec![None, None]);
    assert_eq!(parse_delimited(",,", ",").unwrap(), vec![None, None, None]);

    assert_eq!(parse_delimited("0", ",").unwrap(), vec![Some(0)]);
    assert_eq!(parse_delimited(",1", ",").unwrap(), vec![None, Some(1)]);
    assert_eq!(parse_delimited("2,", ",").unwrap(), vec![Some(2), None]);
    assert_eq!(
        parse_delimited("4,,5,2,", ",").unwrap(),
        vec![Some(4), None, Some(5), Some(2), None]
    );

    assert!(parse_delimited("a", ",").is_err());
    assert!(parse_delimited(",-", ",").is_err());
    assert!(parse_delimited("+,", ",").is_err());
}

pub fn parse_usize_pair(s: &str) -> Result<(usize, usize)> {
    let vals = parse_delimited(s, ",")?;
    if s.is_empty() || vals.len() > 2 {
        return Err(anyhow!("\"N,M\" format expected for this option."));
    }

    let head_raw = vals[0].unwrap_or(0);
    let tail_raw = vals.get(1).unwrap_or(&Some(0)).unwrap_or(0);

    let head = head_raw.try_into();
    let tail = tail_raw.try_into();

    if head.is_err() || tail.is_err() {
        return Err(anyhow!(
            "negative values are not allowed for this option ({:?} gave {:?} and {:?}).",
            s,
            head_raw,
            tail_raw
        ));
    }

    Ok((head.unwrap(), tail.unwrap()))
}

#[test]
fn test_parse_usize_pair() {
    assert!(parse_usize_pair("").is_err());
    assert!(parse_usize_pair(",,").is_err());
    assert!(parse_usize_pair("0,,2").is_err());
    assert!(parse_usize_pair(",1,2").is_err());
    assert!(parse_usize_pair("0,1,2").is_err());
    assert!(parse_usize_pair("x,3").is_err());
    assert!(parse_usize_pair("0,y").is_err());

    assert_eq!(parse_usize_pair(",").unwrap(), (0, 0));
    assert_eq!(parse_usize_pair("1,").unwrap(), (1, 0));
    assert_eq!(parse_usize_pair("1").unwrap(), (1, 0));
    assert_eq!(parse_usize_pair(",3").unwrap(), (0, 3));
    assert_eq!(parse_usize_pair("4,5").unwrap(), (4, 5));

    assert!(parse_usize_pair("-1,").is_err());
    assert!(parse_usize_pair("1,-1").is_err());
}

#[allow(dead_code)]
pub fn parse_isize_pair(s: &str) -> Result<(isize, isize)> {
    let vals = parse_delimited(s, ",")?;
    if vals.len() != 2 {
        return Err(anyhow!("\"N,M\" format expected for this option."));
    }

    let head_raw = vals[0].unwrap_or(0);
    let tail_raw = vals[1].unwrap_or(0);

    let head = head_raw.try_into();
    let tail = tail_raw.try_into();

    if head.is_err() || tail.is_err() {
        return Err(anyhow!(
            "failed to interpret {:?}, which gave {:?} and {:?}, as an isize pair.",
            s,
            head_raw,
            tail_raw
        ));
    }

    Ok((head.unwrap(), tail.unwrap()))
}

#[test]
fn test_parse_isize_pair() {
    assert!(parse_isize_pair("").is_err());
    assert_eq!(parse_isize_pair(",").unwrap(), (0, 0));
    assert_eq!(parse_isize_pair("1,").unwrap(), (1, 0));
    assert_eq!(parse_isize_pair(",3").unwrap(), (0, 3));
    assert_eq!(parse_isize_pair("4,5").unwrap(), (4, 5));

    assert_eq!(parse_isize_pair("-1,").unwrap(), (-1, 0));
    assert_eq!(parse_isize_pair("1,-1").unwrap(), (1, -1));

    assert!(parse_isize_pair("-,").is_err());
    assert!(parse_isize_pair("1,-").is_err());
}

#[allow(dead_code)]
pub fn parse_range(s: &str) -> Result<Range<usize>> {
    let vals = parse_delimited(s, "..")?;
    if vals.len() != 2 {
        return Err(anyhow!("\"N..M\" format expected for this option (got: {:?}).", s));
    }

    if vals.iter().map(|x| x.unwrap_or(0)).any(|x| x < 0) {
        return Err(anyhow!(
            "negative values are not allowed for this option ({:?} gave {:?} and {:?}).",
            s,
            vals[0].unwrap_or(0),
            vals[1].map_or("inf".to_string(), |x| format!("{x}")),
        ));
    }

    let start = vals[0].map_or(Ok(0), |x| x.try_into()).unwrap();
    let end = vals[1].map_or(Ok(usize::MAX), |x| x.try_into()).unwrap();
    if start > end {
        return Err(anyhow!(
            "start pos must not be greater than end pos ({:?} gave {:?} and {:?}).",
            s,
            start,
            end
        ));
    }
    Ok(start..end)
}

#[test]
fn test_parse_range() {
    assert!(parse_range("").is_err());
    assert_eq!(parse_range("..").unwrap(), 0..usize::MAX);
    assert_eq!(parse_range("1..").unwrap(), 1..usize::MAX);
    assert_eq!(parse_range("..3").unwrap(), 0..3);
    assert_eq!(parse_range("4..5").unwrap(), 4..5);

    assert!(parse_range("-1..0").is_err());
    assert!(parse_range("..-1").is_err());
    assert!(parse_range("3..0").is_err());
}

#[test]
fn test_eval_rpn() {
    let vars: HashMap<&[u8], VarAttr> = [
        (b"x".as_slice(), VarAttr { is_array: false, id: 0 }),
        (b"y".as_slice(), VarAttr { is_array: false, id: 1 }),
        (b"b".as_slice(), VarAttr { is_array: true, id: 2 }),
    ]
    .into_iter()
    .collect();
    let get = |id: usize, i: i64| match id {
        0 => 100,
        1 => 7,
        _ => [3, 5, 7, 11][i as usize],
    };

    macro_rules! test {
        ( $input: expr, $expected: expr ) => {{
            let rpn = Rpn::new($input, Some(&vars)).unwrap();
            assert_eq!(rpn.evaluate(get).unwrap(), $expected, "{}", $input);
        }};
    }

    // array elements
    test!("b[0] * 256 + b[1]", 3 * 256 + 5);
    test!("b[1] - b[0]", 2);
    test!("b[0] + b[1]", 8);
    test!("b[1] + b[0]", 8);
    test!("b[0] + b[1] + b[2]", 15);
    test!("b[2] + x + b[0] - b[1]", 105);
    test!("x + b[1] + x - b[1]", 200);
    test!("b[0] + b[0]", 6);
    test!("b[0] - b[0]", 0);
    test!("b[1] * b[0]", 15);
    test!("b[x - 99] - b[1]", 0);

    // zero coefficients
    test!("b[0] * 0", 0);
    test!("b[0] * 0 + 5", 5);
    test!("5 + 0 * b[1]", 5);
    test!("0 * b[0] + b[1]", 5);
    test!("0 * b[0] - b[1 + 1]", -7);

    // non-additive ops
    test!("x * x", 10000);
    test!("x * y * x", 70000);
    test!("2 * x & 3 * x", 200 & 300);
    test!("2 * x | x", 200 | 100);
    test!("2 * x ^ x", 200 ^ 100);
    test!("(x & y) & b[2]", 100 & 7 & 7);
    test!("(x * 2) * 3", 600);
}

// end of eval.rs
