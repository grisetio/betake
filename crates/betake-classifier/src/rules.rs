use std::fmt;

use crate::python_re::PatternFlags;

macro_rules! string_enum {
    ($name:ident { $($variant:ident => $text:literal,)+ }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name {
            $($variant,)+
        }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant,)+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

string_enum! {
    PageClass {
        Ok => "ok",
        Challenge => "challenge",
        Blocked => "blocked",
        Consent => "consent",
        Verification => "verification",
        Error => "error",
        Unclassified => "unclassified",
    }
}

string_enum! {
    ChallengeKind {
        Automatic => "automatic",
        Checkbox => "checkbox",
        Puzzle => "puzzle",
    }
}

string_enum! {
    ChallengeOutcome {
        ClearedAutomatically => "cleared_automatically",
        ClearedByClick => "cleared_by_click",
        Unresolved => "unresolved",
    }
}

string_enum! {
    Zone {
        Title => "title",
        Url => "url",
        Body => "body",
        Frame => "frame",
    }
}

string_enum! {
    Evidence {
        Vendor => "vendor",
        Wording => "wording",
    }
}

string_enum! {
    AbckState {
        Absent => "absent",
        Valid => "valid",
        Invalid => "invalid",
        Unknown => "unknown",
    }
}

impl ChallengeOutcome {
    pub fn is_cleared(self) -> bool {
        match self {
            Self::ClearedAutomatically | Self::ClearedByClick => true,
            Self::Unresolved => false,
        }
    }
}

impl PageClass {
    pub fn is_suspect(self) -> bool {
        match self {
            Self::Challenge | Self::Blocked => true,
            Self::Ok | Self::Consent | Self::Verification | Self::Error | Self::Unclassified => {
                false
            }
        }
    }
}

impl Zone {
    pub fn evidence(self) -> Evidence {
        match self {
            Self::Title | Self::Body => Evidence::Wording,
            Self::Url | Self::Frame => Evidence::Vendor,
        }
    }
}

pub const CLASS_PRECEDENCE: [PageClass; 5] = [
    PageClass::Blocked,
    PageClass::Challenge,
    PageClass::Verification,
    PageClass::Consent,
    PageClass::Error,
];
pub const ABCK_COOKIE: &str = "_abck";
pub const ABCK_MARKERS: [(&str, AbckState); 2] =
    [("~-1~", AbckState::Invalid), ("~0~", AbckState::Valid)];
pub const LOOPBACK_SITE: &str = "<loopback>";
pub const PRIVATE_SITE: &str = "<private>";
pub const MAX_SITE_LENGTH: usize = 253;
pub const BODY_PREFIX_LIMIT: usize = 8_192;
pub const INTERSTITIAL_MAX_LINKS: usize = 8;
pub(crate) const CORROBORATED_MAX_LINKS: usize = 16;
pub const INTERSTITIAL_MAX_CONTROLS: usize = 20;
pub const INTERSTITIAL_MAX_CHARS: usize = 2_500;
pub const CONFIRMING_STATUSES: [u16; 4] = [403, 405, 429, 503];
pub const HTML_CONTENT_TYPES: [&str; 2] = ["text/html", "application/xhtml+xml"];
pub(crate) const SIGN_IN_REQUIRED: &str = r"^((Login|Sign[- ]in) required|(?:please |you (?:must|need to) )?(?:(?:log|sign) in(?: or sign up)?|be (?:logged|signed) in) to (?:continue(?: reading)?|(?:read|view|access|see) (?:this|the) (?:page|article|post|content|story)))[.!]?$";
pub(crate) const VERIFICATION_PROMPT: &str = r"^(?:to continue, please click the box below|(?:please )?(?:complete the (?:verification|security check|challenge) below|verify (?:that )?you are (?:a )?human (?:by completing the action below|to continue))|verifying you are human\. This may take a few seconds|enable JavaScript and cookies to continue|as you were browsing .*your browser made us think you were a bot)";
pub const PRIVATE_SUFFIXES: [&str; 5] = ["local", "internal", "lan", "localdomain", "home.arpa"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentRule {
    pub name: RuleName,
    pub vendor: Vendor,
    pub page_class: Option<PageClass>,
    pub zone: Zone,
    pub pattern: &'static str,
    pub exclude: Option<&'static str>,
    pub flags: PatternFlags,
    pub max_block_chars: Option<usize>,
    pub challenge_kind: Option<ChallengeKind>,
}

impl ContentRule {
    pub fn evidence(&self) -> Evidence {
        self.zone.evidence()
    }

    pub fn is_note(&self) -> bool {
        self.page_class.is_none()
    }

    pub fn is_suspect(&self) -> bool {
        self.evidence() == Evidence::Wording && self.page_class.is_some_and(PageClass::is_suspect)
    }

    pub fn is_flag(&self) -> bool {
        self.is_note() || self.is_suspect() || self.zone == Zone::Frame
    }

    pub fn is_consent_wall(&self) -> bool {
        self.page_class == Some(PageClass::Consent) && self.zone == Zone::Url
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Statuses {
    Listed(&'static [u16]),
    Range(u16, u16),
}

impl Statuses {
    pub fn contains(self, status: u16) -> bool {
        match self {
            Self::Listed(statuses) => statuses.contains(&status),
            Self::Range(first, last) => (first..=last).contains(&status),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CookiePattern {
    Exact(&'static str),
    Prefix(&'static str),
}

impl CookiePattern {
    pub fn matches(self, name: &str) -> bool {
        match self {
            Self::Exact(exact) => name == exact,
            Self::Prefix(prefix) => name.starts_with(prefix),
        }
    }
}

impl fmt::Display for CookiePattern {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(exact) => formatter.write_str(exact),
            Self::Prefix(prefix) => write!(formatter, "{prefix}*"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusRule {
    pub name: RuleName,
    pub vendor: Vendor,
    pub page_class: PageClass,
    pub statuses: Statuses,
    pub cookies: &'static [CookiePattern],
    pub abck: Option<AbckState>,
}

pub fn protection_cookie_patterns() -> Vec<CookiePattern> {
    let mut patterns: Vec<CookiePattern> = Vec::new();
    for rule in &STATUS_RULES {
        let abck = rule.abck.map(|_| CookiePattern::Exact(ABCK_COOKIE));
        for pattern in rule.cookies.iter().copied().chain(abck) {
            if !patterns.contains(&pattern) {
                patterns.push(pattern);
            }
        }
    }
    patterns
}

string_enum! {
    Vendor {
        Google => "google",
        Cloudflare => "cloudflare",
        Datadome => "datadome",
        DatadomeProbable => "datadome_probable",
        Akamai => "akamai",
        Imperva => "imperva",
        Sucuri => "sucuri",
        Kasada => "kasada",
        AwsWaf => "aws_waf",
        Vercel => "vercel",
        Anubis => "anubis",
        NginxLuaAntiDdos => "nginx_lua_anti_ddos",
        Perimeterx => "perimeterx",
        Amazon => "amazon",
        Hcaptcha => "hcaptcha",
        Recaptcha => "recaptcha",
        Geetest => "geetest",
        Brave => "brave",
        Unidentified => "unidentified",
        Duckduckgo => "duckduckgo",
        MicrosoftBing => "microsoft_bing",
        OriginOrWaf => "origin_or_waf",
        Account => "account",
        Consent => "consent",
        Origin => "origin",
    }
}

string_enum! {
    RuleName {
        GoogleSorryUrl => "google_sorry_url",
        GoogleUnusualTrafficText => "google_unusual_traffic_text",
        GoogleConsentUrl => "google_consent_url",
        GoogleConsentText => "google_consent_text",
        GoogleAccountChallengeUrl => "google_account_challenge_url",
        GoogleVerifyItsYouText => "google_verify_its_you_text",
        CloudflareChallengeTitle => "cloudflare_challenge_title",
        CloudflareChallengeUrl => "cloudflare_challenge_url",
        CloudflareSecurityVerificationText => "cloudflare_security_verification_text",
        CloudflareTurnstileWidget => "cloudflare_turnstile_widget",
        CloudflareBlockedText => "cloudflare_blocked_text",
        DatadomeInterstitialFrame => "datadome_interstitial_frame",
        DatadomeCaptchaDelivery => "datadome_captcha_delivery",
        DatadomeDeviceCheckFrame => "datadome_device_check_frame",
        DatadomeAccessRestrictedFrame => "datadome_access_restricted_frame",
        DatadomeBlockedText => "datadome_blocked_text",
        AkamaiReferenceText => "akamai_reference_text",
        AkamaiAccessDeniedTitle => "akamai_access_denied_title",
        ImpervaIncapsulaText => "imperva_incapsula_text",
        ImpervaIncapsulaUrl => "imperva_incapsula_url",
        SucuriText => "sucuri_text",
        KasadaText => "kasada_text",
        AwswafCaptcha => "awswaf_captcha",
        AwswafCaptchaFrame => "awswaf_captcha_frame",
        VercelCheckpoint => "vercel_checkpoint",
        VercelCheckpointText => "vercel_checkpoint_text",
        AnubisPow => "anubis_pow",
        NginxLuaAntiDdosTitle => "nginx_lua_anti_ddos_title",
        PerimeterxPressHold => "perimeterx_press_hold",
        PerimeterxUrl => "perimeterx_url",
        AmazonRobotCheckText => "amazon_robot_check_text",
        AmazonValidatecaptchaUrl => "amazon_validatecaptcha_url",
        HcaptchaChallenge => "hcaptcha_challenge",
        HcaptchaChallengeText => "hcaptcha_challenge_text",
        RecaptchaImageGrid => "recaptcha_image_grid",
        RecaptchaChallenge => "recaptcha_challenge",
        RecaptchaChallengeFrame => "recaptcha_challenge_frame",
        GeetestCaptcha => "geetest_captcha",
        BraveSearchPow => "brave_search_pow",
        BotCheckTitle => "bot_check_title",
        DuckduckgoAnomalyChallenge => "duckduckgo_anomaly_challenge",
        BingSolveChallengeText => "bing_solve_challenge_text",
        BotCheckText => "bot_check_text",
        Http403Title => "http_403_title",
        Http429Title => "http_429_title",
        Http403Text => "http_403_text",
        Http429Text => "http_429_text",
        IpBlockedText => "ip_blocked_text",
        AccountVerificationText => "account_verification_text",
        AccountVerificationUrl => "account_verification_url",
        ConsentWallUrl => "consent_wall_url",
        ConsentWallTitle => "consent_wall_title",
        CookieBannerButtons => "cookie_banner_buttons",
        CaptchaBadgeOrForm => "captcha_badge_or_form",
        LoginWall => "login_wall",
        AkamaiAbckRejected => "akamai_abck_rejected",
        CloudflareCookieForbidden => "cloudflare_cookie_forbidden",
        DatadomeCookieForbidden => "datadome_cookie_forbidden",
        PerimeterxCookieForbidden => "perimeterx_cookie_forbidden",
        ImpervaCookieForbidden => "imperva_cookie_forbidden",
        AwsWafCookieForbidden => "aws_waf_cookie_forbidden",
        Http429Status => "http_429_status",
        Http403Status => "http_403_status",
        Http5xxStatus => "http_5xx_status",
    }
}

pub const CONTENT_RULES: [ContentRule; 55] = [
    ContentRule {
        name: RuleName::GoogleSorryUrl,
        vendor: Vendor::Google,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Url,
        pattern: r"^https?://[^/]*google\.[a-z.]+/sorry/",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::GoogleUnusualTrafficText,
        vendor: Vendor::Google,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"unusual traffic from your computer network|Our systems have detected unusual traffic",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(6000),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::GoogleConsentUrl,
        vendor: Vendor::Google,
        page_class: Some(PageClass::Consent),
        zone: Zone::Url,
        pattern: r"^https?://(consent\.(google|youtube)\.[a-z.]+|[^/]*google\.[a-z.]+/consent)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::GoogleConsentText,
        vendor: Vendor::Google,
        page_class: Some(PageClass::Consent),
        zone: Zone::Body,
        pattern: r"Before you continue to (Google|YouTube)|Avant d.acc.der . (Google|YouTube)|Bevor Sie zu (Google|YouTube)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(4000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::GoogleAccountChallengeUrl,
        vendor: Vendor::Google,
        page_class: Some(PageClass::Verification),
        zone: Zone::Url,
        pattern: r"^https?://accounts\.google\.[a-z.]+/(signin/v2/challenge|v3/signin/challenge|signin/rejected|signin/confirmidentifier|speedbump)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::GoogleVerifyItsYouText,
        vendor: Vendor::Google,
        page_class: Some(PageClass::Verification),
        zone: Zone::Body,
        pattern: r"Verify it.s you|Confirm it.s you|Confirmez que c.est bien vous|V.rifiez qu.il s.agit bien de vous|This browser or app may not be secure|Couldn.t sign you in",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::CloudflareChallengeTitle,
        vendor: Vendor::Cloudflare,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Title,
        pattern: r"^(Just a moment\.\.\.|Un instant\.\.\.|Einen Moment[^.]*\.\.\.|Un momento[^.]*\.\.\.|Attention Required! \| Cloudflare|Checking your browser[^.]*|V.rification de s.curit.)$",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::CloudflareChallengeUrl,
        vendor: Vendor::Cloudflare,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Url,
        pattern: r"[?&]__cf_chl_(rt_tk|tk|jschl_tk|f_tk)=|^https?://[^/?#]+/cdn-cgi/challenge-platform/|^https?://(?:[^/?#]*\.)?(?:challenges\.cloudflare\.com)(?:[.:][^/?#]*)?(?:[/?#]|$)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::CloudflareSecurityVerificationText,
        vendor: Vendor::Cloudflare,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Performing security verification|Verify you are human by completing the action below|needs to review the security of your connection|Checking if the site connection is secure|Verifying you are human\. This may take a few seconds|This website uses a security service to protect against malicious bots",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(6000),
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::CloudflareTurnstileWidget,
        vendor: Vendor::Cloudflare,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Frame,
        pattern: r"^https?://(?:[^/?#]*\.)?(?:challenges\.cloudflare\.com)(?:[.:][^/?#]*)?(?:[/?#]|$)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(3000),
        challenge_kind: Some(ChallengeKind::Checkbox),
    },
    ContentRule {
        name: RuleName::CloudflareBlockedText,
        vendor: Vendor::Cloudflare,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r"Sorry, you have been blocked|used Cloudflare to restrict access|You are being rate limited|Error (code )?(1005|1006|1010|1012|1015|1020)\W[\s\S]*Ray ID: ?[0-9a-f]{16}",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(6000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::DatadomeInterstitialFrame,
        vendor: Vendor::Datadome,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Frame,
        pattern: r"^https?://(?:[^/?#]*\.)?(?:captcha-delivery\.com)(?:[.:][^/?#]*)?/interstitial",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(8000),
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::DatadomeCaptchaDelivery,
        vendor: Vendor::Datadome,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Frame,
        pattern: r"^https?://(?:[^/?#]*\.)?(?:captcha-delivery\.com)(?:[.:][^/?#]*)?(?:[/?#]|$)",
        exclude: Some(r"captcha-delivery\.com/interstitial"),
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(8000),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::DatadomeDeviceCheckFrame,
        vendor: Vendor::DatadomeProbable,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Verifying the device\.\.\.|The requested content will be available after verification",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(3000),
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::DatadomeAccessRestrictedFrame,
        vendor: Vendor::DatadomeProbable,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r"Access is temporarily restricted|Access to this page has been denied because we believe you are using automation tools|We detected unusual activity from your device or network",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(6000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::DatadomeBlockedText,
        vendor: Vendor::Datadome,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r"Please enable JS and disable any ad blocker",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::AkamaiReferenceText,
        vendor: Vendor::Akamai,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r#"Reference #\d+\.[0-9a-f]+\.\d+\.[0-9a-f]+|errors\.edgesuite\.net/\d+\.[0-9a-f]+\.\d+\.[0-9a-f]+|You don.t have permission to access "https?://[^"]*" on this server"#,
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(3000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::AkamaiAccessDeniedTitle,
        vendor: Vendor::Akamai,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Title,
        pattern: r"^Access Denied$",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::ImpervaIncapsulaText,
        vendor: Vendor::Imperva,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r"Pardon Our Interruption|your browser made us think you were a bot|Incapsula incident ID: ?\d",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(4000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::ImpervaIncapsulaUrl,
        vendor: Vendor::Imperva,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Url,
        pattern: r"^https?://[^/?#]+/_Incapsula_Resource",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::SucuriText,
        vendor: Vendor::Sucuri,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r"Access Denied - Sucuri Website Firewall|Sucuri Website Firewall - Access Denied",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(4000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::KasadaText,
        vendor: Vendor::Kasada,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Frame,
        pattern: r"[?&](x-kpsdk-[a-z]+|KPSDK)([=&#]|$)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(4000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::AwswafCaptcha,
        vendor: Vendor::AwsWaf,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Solve the puzzle to continue",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(6000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::AwswafCaptchaFrame,
        vendor: Vendor::AwsWaf,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Frame,
        pattern: r"^https?://(?:[^/?#]*\.)?(?:awswaf\.com)(?:[.:][^/?#]*)?(?:[/?#]|$)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(6000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::VercelCheckpoint,
        vendor: Vendor::Vercel,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Title,
        pattern: r"^Vercel Security Checkpoint$",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::VercelCheckpointText,
        vendor: Vendor::Vercel,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"We.re verifying your browser",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(4000),
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::AnubisPow,
        vendor: Vendor::Anubis,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Making sure you.re not a bot",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::NginxLuaAntiDdosTitle,
        vendor: Vendor::NginxLuaAntiDdos,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Title,
        pattern: r"(^|\| )Anti-DDoS Flood Protection and Firewall$",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::PerimeterxPressHold,
        vendor: Vendor::Perimeterx,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Press (&|&amp;) Hold|It.s Time for a Human Check|Please verify you are a human",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::PerimeterxUrl,
        vendor: Vendor::Perimeterx,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Url,
        pattern: r"^https?://(?:[^/?#]*\.)?(?:perimeterx\.net|px-cdn\.net)(?:[.:][^/?#]*)?(?:[/?#]|$)|^https?://[^/?#]+/px/captcha",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::AmazonRobotCheckText,
        vendor: Vendor::Amazon,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Sorry, we just need to make sure you.re not a robot|Enter the characters you see below|Type the characters you see in this image|To discuss automated access to Amazon data",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(4000),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::AmazonValidatecaptchaUrl,
        vendor: Vendor::Amazon,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Url,
        pattern: r"^https?://[^/?#]*amazon\.[a-z.]+/(errors/validateCaptcha|ap/cvf|ap/captcha)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::HcaptchaChallenge,
        vendor: Vendor::Hcaptcha,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Frame,
        pattern: r"^https?://(?:[^/?#]*\.)?(?:newassets\.hcaptcha\.com)(?:[.:][^/?#]*)?(?:[/?#]|$)",
        exclude: Some(
            r#"textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit"#,
        ),
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::HcaptchaChallengeText,
        vendor: Vendor::Hcaptcha,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Please complete the security check|Select all images",
        exclude: Some(
            r#"textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit"#,
        ),
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::RecaptchaImageGrid,
        vendor: Vendor::Recaptcha,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"recaptcha challenge expires|Select all (images|squares) with",
        exclude: Some(
            r#"textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit"#,
        ),
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(1500),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::RecaptchaChallenge,
        vendor: Vendor::Recaptcha,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"I.m not a robot|I am not a robot|Je ne suis pas un robot",
        exclude: Some(
            r#"textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit"#,
        ),
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(1500),
        challenge_kind: Some(ChallengeKind::Checkbox),
    },
    ContentRule {
        name: RuleName::RecaptchaChallengeFrame,
        vendor: Vendor::Recaptcha,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Frame,
        pattern: r"^https?://(?:[^/?#]*\.)?(?:google\.[a-z.]+)(?:[.:][^/?#]*)?/recaptcha/(api2|enterprise)/(bframe|anchor)",
        exclude: Some(
            r#"textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit"#,
        ),
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: Some(ChallengeKind::Checkbox),
    },
    ContentRule {
        name: RuleName::GeetestCaptcha,
        vendor: Vendor::Geetest,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Frame,
        pattern: r"^https?://(?:[^/?#]*\.)?(?:geetest\.com)(?:[.:][^/?#]*)?(?:[/?#]|$)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(3000),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::BraveSearchPow,
        vendor: Vendor::Brave,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Verifying you.re not a bot|Switch to traditional CAPTCHA",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(1200),
        challenge_kind: Some(ChallengeKind::Automatic),
    },
    ContentRule {
        name: RuleName::BotCheckTitle,
        vendor: Vendor::Unidentified,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Title,
        pattern: r"^(Bot check|(Human Verification|Security verification|Verify (that )?you are (a )?human|Are you a robot\??|Pardon Our Interruption)( \| .+)?|Verifying Connection|Security check( \|.*)?|Robot Check|Captcha|CAPTCHA|Please verify you are a human|Verification Required|Access to this page has been denied|Verify your identity|One more step|DDoS protection by .*)$",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::DuckduckgoAnomalyChallenge,
        vendor: Vendor::Duckduckgo,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"bots use DuckDuckGo too|Select all squares containing a duck",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(3000),
        challenge_kind: Some(ChallengeKind::Puzzle),
    },
    ContentRule {
        name: RuleName::BingSolveChallengeText,
        vendor: Vendor::MicrosoftBing,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Veuillez r.soudre le d.fi ci-dessous|Please solve the challenge below to continue",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(3000),
        challenge_kind: Some(ChallengeKind::Checkbox),
    },
    ContentRule {
        name: RuleName::BotCheckText,
        vendor: Vendor::Unidentified,
        page_class: Some(PageClass::Challenge),
        zone: Zone::Body,
        pattern: r"Let.s confirm you are human|Complete the security check before|complete the (verification|security check|challenge)( below)? to continue|confirm you are (a )?human|verify (that )?you are (a )?human|Verifying your connection|Verification successful\. You will now be taken|automated (queries|requests)|suspicious activity from your|not a robot|are you a robot|verify you.re (a )?human",
        exclude: Some(
            r#"textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit"#,
        ),
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(1500),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::Http403Title,
        vendor: Vendor::OriginOrWaf,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Title,
        pattern: r"(^|\| |- |: )(403( Error)?|403 Forbidden|Forbidden|HTTP 403|Error 403|Access Forbidden)( Error)?( \|.*)?$",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::Http429Title,
        vendor: Vendor::OriginOrWaf,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Title,
        pattern: r"(^|\| |- )(429( Too Many Requests| Error)?|Too Many Requests|Error 429)( \|.*)?$",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::Http403Text,
        vendor: Vendor::OriginOrWaf,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r"Access Denied \(Error 403\)|^403 Forbidden$|^HTTP ERROR 403|You don.t have permission to access this resource|Access to this page is forbidden|Your access to this (site|page) has been (limited|blocked|denied)|Request blocked|^You have been blocked|Vous avez .t. bloqu|\(HTTP 403\)",
        exclude: None,
        flags: PatternFlags::IgnoreCaseMultiline,
        max_block_chars: Some(2500),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::Http429Text,
        vendor: Vendor::OriginOrWaf,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r"429 Too Many Requests|Too many requests|You have exceeded the rate limit|rate limit exceeded|HTTP ERROR 429",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::IpBlockedText,
        vendor: Vendor::OriginOrWaf,
        page_class: Some(PageClass::Blocked),
        zone: Zone::Body,
        pattern: r"Your IP (address )?(has been|is) (blocked|banned|temporarily)|IP address has been blocked|Your request has been blocked",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(3000),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::AccountVerificationText,
        vendor: Vendor::Account,
        page_class: Some(PageClass::Verification),
        zone: Zone::Body,
        pattern: r"Verify your identity|Verify your account|Confirm your identity|unusual (sign-in|login) activity|Your account (is|has been) (locked|suspended|temporarily disabled)|Enter the code (we|that we) sent|security code we sent|Check your email for a (code|link)|V.rifiez votre identit.|Confirmez votre identit.",
        exclude: Some(r"Log in or sign up for"),
        flags: PatternFlags::IgnoreCase,
        max_block_chars: Some(2500),
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::AccountVerificationUrl,
        vendor: Vendor::Account,
        page_class: Some(PageClass::Verification),
        zone: Zone::Url,
        pattern: r"/(checkpoint|challenge/(totp|ipp|pwd)|two-factor|verify-identity|identity/verify|account-locked)(/|\?|$)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::ConsentWallUrl,
        vendor: Vendor::Consent,
        page_class: Some(PageClass::Consent),
        zone: Zone::Url,
        pattern: r"^https?://consent\.|^https?://[^/]*/(consent|cookie-consent|cookies/consent)(/|\?|$)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::ConsentWallTitle,
        vendor: Vendor::Consent,
        page_class: Some(PageClass::Consent),
        zone: Zone::Title,
        pattern: r"^(Before you continue.*|Avant de continuer.*|Cookie (consent|preferences|settings)|Consent|Consentement|Your privacy choices)$",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::CookieBannerButtons,
        vendor: Vendor::Consent,
        page_class: None,
        zone: Zone::Body,
        pattern: r"(Accept all|Tout accepter|Accepter)[^\n]{0,80}\n?[^\n]{0,80}(Reject all|Tout refuser|Refuser)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::CaptchaBadgeOrForm,
        vendor: Vendor::Recaptcha,
        page_class: None,
        zone: Zone::Body,
        pattern: r"protected by (re)?captcha|reCAPTCHA|hCaptcha",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
    ContentRule {
        name: RuleName::LoginWall,
        vendor: Vendor::Account,
        page_class: None,
        zone: Zone::Url,
        pattern: r"/(login|signin|sign-in|authwall|connexion)(/|\?|$)",
        exclude: None,
        flags: PatternFlags::IgnoreCase,
        max_block_chars: None,
        challenge_kind: None,
    },
];

pub const STATUS_RULES: [StatusRule; 9] = [
    StatusRule {
        name: RuleName::AkamaiAbckRejected,
        vendor: Vendor::Akamai,
        page_class: PageClass::Blocked,
        statuses: Statuses::Listed(&[403]),
        cookies: &[],
        abck: Some(AbckState::Invalid),
    },
    StatusRule {
        name: RuleName::CloudflareCookieForbidden,
        vendor: Vendor::Cloudflare,
        page_class: PageClass::Blocked,
        statuses: Statuses::Listed(&[403, 429]),
        cookies: &[
            CookiePattern::Exact("cf_clearance"),
            CookiePattern::Exact("__cf_bm"),
            CookiePattern::Exact("__cflb"),
        ],
        abck: None,
    },
    StatusRule {
        name: RuleName::DatadomeCookieForbidden,
        vendor: Vendor::Datadome,
        page_class: PageClass::Blocked,
        statuses: Statuses::Listed(&[403, 429]),
        cookies: &[CookiePattern::Exact("datadome")],
        abck: None,
    },
    StatusRule {
        name: RuleName::PerimeterxCookieForbidden,
        vendor: Vendor::Perimeterx,
        page_class: PageClass::Blocked,
        statuses: Statuses::Listed(&[403, 429]),
        cookies: &[CookiePattern::Prefix("_px")],
        abck: None,
    },
    StatusRule {
        name: RuleName::ImpervaCookieForbidden,
        vendor: Vendor::Imperva,
        page_class: PageClass::Blocked,
        statuses: Statuses::Listed(&[403, 429]),
        cookies: &[
            CookiePattern::Prefix("incap_ses_"),
            CookiePattern::Prefix("visid_incap_"),
            CookiePattern::Exact("reese84"),
        ],
        abck: None,
    },
    StatusRule {
        name: RuleName::AwsWafCookieForbidden,
        vendor: Vendor::AwsWaf,
        page_class: PageClass::Blocked,
        statuses: Statuses::Listed(&[403, 405]),
        cookies: &[CookiePattern::Exact("aws-waf-token")],
        abck: None,
    },
    StatusRule {
        name: RuleName::Http429Status,
        vendor: Vendor::OriginOrWaf,
        page_class: PageClass::Blocked,
        statuses: Statuses::Listed(&[429]),
        cookies: &[],
        abck: None,
    },
    StatusRule {
        name: RuleName::Http403Status,
        vendor: Vendor::OriginOrWaf,
        page_class: PageClass::Blocked,
        statuses: Statuses::Listed(&[403]),
        cookies: &[],
        abck: None,
    },
    StatusRule {
        name: RuleName::Http5xxStatus,
        vendor: Vendor::Origin,
        page_class: PageClass::Error,
        statuses: Statuses::Range(500, 599),
        cookies: &[],
        abck: None,
    },
];
