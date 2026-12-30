#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Code {
    Invalid,
    Unknown,
    Duplicate,
    Limit,
    Reference,
    Newer,
    Missing,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Unknown => "unknown",
            Self::Duplicate => "duplicate",
            Self::Limit => "limit",
            Self::Reference => "reference",
            Self::Newer => "newer",
            Self::Missing => "missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    pub place: String,
    pub code: Code,
    pub text: String,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Problems {
    pub first: Vec<Problem>,
    pub more: usize,
}

impl Problems {
    /// Adds a problem; past the first 100 it is only counted.
    pub fn add(&mut self, path: &str, code: Code, msg: &str) {
        if self.first.len() < 100 {
            self.first.push(Problem {
                place: path.into(),
                code,
                text: msg.into(),
            })
        } else {
            self.more += 1
        }
    }
    pub(crate) fn result(self) -> Result<(), Self> {
        if self.first.is_empty() {
            Ok(())
        } else {
            Err(self)
        }
    }
}

pub(crate) fn child(path: &str, key: &str) -> String {
    format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
}

// JSON maps may sort their keys. Retain source positions so even the cutoff
// at 100 refers to the first errors in the file.
#[derive(Default)]
pub(crate) struct Diagnostics {
    positions: std::collections::BTreeMap<(usize, String), usize>,
    problems: Problems,
}

impl Diagnostics {
    pub fn record(&mut self, parent: usize, key: &str) -> usize {
        let position = self.positions.len() + 1;
        self.positions.insert((parent, key.to_owned()), position);
        position
    }

    fn position(&self, path: &str) -> usize {
        let mut parent = 0;
        for key in path.split('/').skip(1) {
            let key = key.replace("~1", "/").replace("~0", "~");
            let Some(&next) = self.positions.get(&(parent, key)) else {
                break;
            };
            parent = next;
        }
        parent
    }

    pub fn add(&mut self, path: &str, code: Code, msg: &str) {
        let position = self.position(path);
        let index = self
            .problems
            .first
            .partition_point(|p| self.position(&p.place) <= position);
        if self.problems.first.len() == 100 {
            self.problems.more += 1;
            if index == 100 {
                return;
            }
            self.problems.first.pop();
        }
        self.problems.first.insert(
            index,
            Problem {
                place: path.into(),
                code,
                text: msg.into(),
            },
        );
    }

    pub fn take_result(&mut self) -> Result<(), Problems> {
        std::mem::take(&mut self.problems).result()
    }
}

#[test]
fn compact_positions() {
    let mut json = format!("[{}]", vec!["{}"; 1000].join(","));
    for _ in 0..29 {
        json = format!(r#"{{"{}":{json}}}"#, "x".repeat(64));
    }
    let mut d = Diagnostics::default();
    crate::read::read(json.as_bytes(), &mut d).unwrap();
    let bytes: usize = d
        .positions
        .keys()
        .map(|(_, key)| key.capacity() + size_of::<(usize, String, usize)>())
        .sum();
    assert!(bytes < 128 * 1024, "{bytes} bytes");
}
