use crate::registry::LiveSuiteSpec;

mod smoke;
mod titles;

pub const ALL: &[&LiveSuiteSpec] = &[&smoke::SUITE, &titles::SUITE];
