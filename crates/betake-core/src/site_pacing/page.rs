#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageClass {
    Ok,
    Challenge,
    Blocked,
    Consent,
    Verification,
    Error,
    Unclassified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChallengeOutcome {
    ClearedAutomatically,
    ClearedByClick,
    Unresolved,
}

pub const fn opens_breaker(page_class: PageClass, outcome: Option<ChallengeOutcome>) -> bool {
    match page_class {
        PageClass::Challenge => match outcome {
            None | Some(ChallengeOutcome::Unresolved) => true,
            Some(ChallengeOutcome::ClearedAutomatically | ChallengeOutcome::ClearedByClick) => {
                false
            }
        },
        PageClass::Blocked => true,
        PageClass::Ok
        | PageClass::Consent
        | PageClass::Verification
        | PageClass::Error
        | PageClass::Unclassified => false,
    }
}
