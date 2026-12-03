//! How issues name one another: an issue by its checkout and number
//! ([`IssueRef`], `checkout#n`), and what an issue was filed from
//! ([`Filed`]), which the tracker keeps as data when the issue is added. Both
//! are words within Issue (ADR 0007), no concept of their own.

use std::fmt;

use serde::{Deserialize, Serialize};

/// An issue by its checkout and number, written `checkout#n`: the one
/// reading of that text, a malformed one an error, never issue 0.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct IssueRef {
    pub checkout: String,
    pub number: u64,
}

impl IssueRef {
    pub fn new(checkout: &str, number: u64) -> IssueRef {
        IssueRef { checkout: checkout.into(), number }
    }

    /// `checkout#n` as the issue it names, or why it names none.
    pub fn parse(text: &str) -> Result<IssueRef, String> {
        let bad = || format!("`{text}`: name an issue as checkout#n, e.g. web#3");
        let (checkout, number) = text.rsplit_once('#').ok_or_else(bad)?;
        let number: u64 = number.parse().map_err(|_| bad())?;
        if checkout.is_empty() || number == 0 {
            return Err(bad());
        }
        Ok(IssueRef::new(checkout, number))
    }
}

impl fmt::Display for IssueRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.checkout, self.number)
    }
}

impl TryFrom<String> for IssueRef {
    type Error = String;
    fn try_from(text: String) -> Result<IssueRef, String> {
        IssueRef::parse(&text)
    }
}

impl From<IssueRef> for String {
    fn from(r: IssueRef) -> String {
        r.to_string()
    }
}

/// What an issue was filed from: issue `from`, closed, filed again on the
/// owner's answer; with `overrules`, filed to carry out the owner's
/// overrule of that Decided record, made in `from`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filed {
    pub from: IssueRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrules: Option<u64>,
}

impl Filed {
    /// What an issue opened before it was kept as data says it was filed
    /// from, read from its title and body: each part, if they say it.
    pub fn read(title: &str, body: &str) -> (Option<IssueRef>, Option<u64>) {
        let overrules = crate::decided::overrule_titled(title);
        let from = body.lines().find_map(|l| {
            let named = l.strip_prefix(REFILED).or_else(|| l.split_once(OVERRULED_IN).map(|(_, r)| r))?;
            IssueRef::parse(named.split_once(',')?.0).ok()
        });
        (from, overrules)
    }
}

/// What the line of an issue filed again opens with, before the one it was filed from.
const REFILED: &str = "Filed again from ";

/// What an overrule's follow-up says before the issue its record was made in.
pub(crate) const OVERRULED_IN: &str = ", a decision made in ";

/// The line of an issue filed again that names the closed one it was filed from.
pub fn refiled_from(closed: &IssueRef) -> String {
    format!("{REFILED}{closed}, closed, on the owner's answer on Feishu.")
}
