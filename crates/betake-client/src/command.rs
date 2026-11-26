use betake_protocol::{Object, SkillHash};
use betake_registry::Operation;

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCommand {
    pub operation: Operation,
    pub arguments: Object,
    pub json: bool,
    pub debug: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub skill_hash: SkillHash,
}
