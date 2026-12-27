//! Which conditional recipient the answers of earlier signers choose.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// What a signer finished with. A field that nobody finished yet has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer<'a> {
    Checked(bool),
    Text(&'a str),
}

/// What a filter compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldType {
    Checkbox,
    Text,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Predicate {
    /// Of a text, exactly.
    Equals(String),
    /// Of a checkbox.
    Selected(bool),
    Filled,
    Greater(String),
    GreaterEqual(String),
    Less(String),
    LessEqual(String),
}

impl Predicate {
    /// None if the field can't be asked this, or not with this value.
    pub fn parse(operator: &str, value: Option<&str>, of: FieldType) -> Option<Predicate> {
        let checked = || match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("true") => Some(true),
            Some("false") => Some(false),
            _ => None,
        };
        let none = value.is_none_or(|v| v.trim().is_empty());
        let number = || value.map(str::trim).filter(|v| parts(v).is_some());
        let number = || number().map(str::to_owned);
        Some(match (operator.trim().to_ascii_lowercase().as_str(), of) {
            ("equals", FieldType::Checkbox) => Self::Selected(checked()?),
            ("selected", FieldType::Checkbox) if none => Self::Selected(true),
            ("selected", FieldType::Checkbox) => Self::Selected(checked()?),
            ("equals", FieldType::Text) => Self::Equals(value?.to_owned()),
            ("filled", FieldType::Text) if none || checked() == Some(true) => Self::Filled,
            ("greaterthan", FieldType::Text) => Self::Greater(number()?),
            ("greaterthanequals", FieldType::Text) => Self::GreaterEqual(number()?),
            ("lessthan", FieldType::Text) => Self::Less(number()?),
            ("lessthanequals", FieldType::Text) => Self::LessEqual(number()?),
            _ => return None,
        })
    }

    fn holds(&self, answer: Option<Answer<'_>>) -> bool {
        let compares = |to: &str, test: fn(Ordering) -> bool| match answer {
            Some(Answer::Text(text)) => compare(text.trim(), to).is_some_and(test),
            _ => false,
        };
        match self {
            Self::Equals(want) => answer == Some(Answer::Text(want)),
            Self::Selected(want) => answer == Some(Answer::Checked(*want)),
            Self::Filled => matches!(answer, Some(Answer::Text(t)) if !t.trim().is_empty()),
            Self::Greater(to) => compares(to, Ordering::is_gt),
            Self::GreaterEqual(to) => compares(to, Ordering::is_ge),
            Self::Less(to) => compares(to, Ordering::is_lt),
            Self::LessEqual(to) => compares(to, Ordering::is_le),
        }
    }
}

/// Two decimal numbers, compared exactly. None if one isn't one.
fn compare(a: &str, b: &str) -> Option<Ordering> {
    let ((a_minus, a), (b_minus, b)) = (parts(a)?, parts(b)?);
    Some(match (a_minus, b_minus) {
        (false, true) => Ordering::Greater,
        (true, false) => Ordering::Less,
        (false, false) => size(a, b),
        (true, true) => size(b, a),
    })
}

fn size(a: (&str, &str), b: (&str, &str)) -> Ordering {
    (a.0.len(), a.0, a.1).cmp(&(b.0.len(), b.0, b.1))
}

/// Whether it is below zero, its digits before the point without leading zeros
/// and those after it without trailing ones.
fn parts(text: &str) -> Option<(bool, (&str, &str))> {
    let (minus, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, after) = digits.split_once('.').unwrap_or((digits, "0"));
    let all = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !all(whole) || !all(after) {
        return None;
    }
    let (whole, after) = (whole.trim_start_matches('0'), after.trim_end_matches('0'));
    let zero = whole.is_empty() && after.is_empty();
    Some((minus && !zero, (whole, after)))
}

/// One test of a placed field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundFilter {
    pub placed_id: Uuid,
    /// Whose field it is.
    pub recipient: u32,
    pub predicate: Predicate,
}

/// Every filter has to hold.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundCondition {
    pub order: u32,
    pub label: String,
    pub filters: Vec<BoundFilter>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundRule {
    pub order: u32,
    pub conditions: Vec<BoundCondition>,
}

/// An option of a rule's group. Labels may repeat in another rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionKey {
    pub rule_order: u32,
    pub label: String,
}

/// The option that `answers` choose. An option matches if all its conditions
/// do. The first rule with a match counts, and in it the match with the first
/// condition.
pub fn choose<'a>(
    answers: impl Fn(&BoundFilter) -> Option<Answer<'a>>,
    rules: &[BoundRule],
) -> Option<OptionKey> {
    let mut rules: Vec<_> = rules.iter().collect();
    rules.sort_by_key(|rule| rule.order);
    rules.into_iter().find_map(|rule| {
        let fails = |c: &&BoundCondition| {
            c.filters.is_empty() || c.filters.iter().any(|f| !f.predicate.holds(answers(f)))
        };
        let failed: Vec<_> = rule.conditions.iter().filter(fails).collect();
        let found = rule
            .conditions
            .iter()
            .filter(|c| failed.iter().all(|f| f.label != c.label))
            .min_by_key(|c| c.order)?;
        Some(OptionKey {
            rule_order: rule.order,
            label: found.label.clone(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(n: u128, predicate: Predicate) -> BoundFilter {
        BoundFilter {
            placed_id: Uuid::from_u128(n),
            recipient: 1,
            predicate,
        }
    }
    fn condition(order: u32, label: &str, filters: Vec<BoundFilter>) -> BoundCondition {
        BoundCondition {
            order,
            label: label.into(),
            filters,
        }
    }
    fn chosen(rules: &[BoundRule], answers: &[(u128, Answer<'_>)]) -> Option<(u32, String)> {
        let answer = |f: &BoundFilter| {
            let found = answers
                .iter()
                .find(|(n, _)| Uuid::from_u128(*n) == f.placed_id);
            found.map(|(_, a)| *a)
        };
        choose(answer, rules).map(|key| (key.rule_order, key.label))
    }

    #[test]
    fn opposite_answers() {
        let one = |order, label, want| {
            condition(order, label, vec![filter(1, Predicate::Selected(want))])
        };
        let rules = [BoundRule {
            order: 0,
            conditions: vec![one(1, "a", false), one(2, "b", true)],
        }];
        let of = |checked| chosen(&rules, &[(1, Answer::Checked(checked))]);
        assert_eq!(of(false), Some((0, "a".into())));
        assert_eq!(of(true), Some((0, "b".into())));
        // Nobody finished it.
        assert_eq!(chosen(&rules, &[]), None);
    }

    #[test]
    fn target_order() {
        let yes = || filter(1, Predicate::Filled);
        let no = || filter(2, Predicate::Filled);
        let rule = |order, conditions| BoundRule { order, conditions };
        let answers = [(1, Answer::Text("x")), (2, Answer::Text(" "))];
        let of = |rules: &[BoundRule]| chosen(rules, &answers);
        // Every filter, and every condition of a label.
        let both = condition(1, "a", vec![yes(), no()]);
        assert_eq!(of(&[rule(0, vec![both])]), None);
        let half = vec![
            condition(1, "a", vec![yes()]),
            condition(2, "a", vec![no()]),
            condition(3, "b", vec![yes()]),
        ];
        assert_eq!(of(&[rule(0, half)]), Some((0, "b".into())));
        // The first condition, then the first rule, wherever they stand.
        let two = |a, b| vec![condition(9, a, vec![yes()]), condition(4, b, vec![yes()])];
        let rules = [rule(5, two("a", "b")), rule(3, two("c", "a"))];
        assert_eq!(of(&rules), Some((3, "a".into())));
        assert_eq!(of(&[rule(0, vec![condition(1, "a", vec![])])]), None);
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn predicates() {
        use FieldType::*;
        let holds = |op, value, of, answer| {
            let predicate = Predicate::parse(op, value, of).unwrap();
            predicate.holds(Some(answer))
        };
        assert!(holds(
            "equals",
            Some("True"),
            Checkbox,
            Answer::Checked(true)
        ));
        assert!(holds("selected", None, Checkbox, Answer::Checked(true)));
        assert!(!holds("selected", None, Checkbox, Answer::Checked(false)));
        assert!(holds("equals", Some("Yes"), Text, Answer::Text("Yes")));
        assert!(!holds("equals", Some("Yes"), Text, Answer::Text("yes")));
        for (op, value, text, want) in [
            ("greaterThan", "10", "9.99", false),
            ("greaterThan", "10", "10.0", false),
            ("greaterThan", "10", "10.01", true),
            ("greaterThanEquals", "010", "10", true),
            ("lessThan", "0.3", "0.29999999999999999999", true),
            ("lessThan", "-1", "-2", true),
            ("lessThan", "-1", "1", false),
            ("lessThanEquals", "0", "-0.0", true),
            ("lessThan", "100", "99", true),
            ("lessThan", "100", "", false),
            ("lessThan", "100", "1e1", false),
        ] {
            let got = holds(op, Some(value), Text, Answer::Text(text));
            assert_eq!(got, want, "{text} {op} {value}");
        }
        for (op, value, of) in [
            ("equals", None, Text),
            ("equals", Some("maybe"), Checkbox),
            ("selected", None, Text),
            ("filled", None, Checkbox),
            ("filled", Some("false"), Text),
            ("greaterThan", Some("many"), Text),
            ("greaterThan", Some("1"), Checkbox),
            ("contains", Some("x"), Text),
        ] {
            assert_eq!(Predicate::parse(op, value, of), None, "{op} {value:?}");
        }
    }
}
