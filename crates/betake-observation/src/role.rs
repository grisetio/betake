use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Role(String);

impl Role {
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        (!text.is_empty() && !text.contains(['\r', '\n', '\0'])).then_some(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn aria(&self) -> Option<AriaRole> {
        AriaRole::parse(&self.0)
    }

    pub fn is_text(&self) -> bool {
        self.0 == "text"
    }

    pub fn is_document(&self) -> bool {
        self.aria() == Some(AriaRole::Document)
    }

    pub fn is_interactive(&self) -> bool {
        self.aria().is_some_and(AriaRole::is_interactive)
    }

    pub fn is_dialog(&self) -> bool {
        self.aria().is_some_and(AriaRole::is_dialog)
    }

    pub fn takes_named_ref(&self) -> bool {
        self.aria().is_some_and(AriaRole::takes_named_ref)
    }

    pub fn may_show_media(&self, name: Option<&str>) -> bool {
        self.aria().is_some_and(AriaRole::is_media) && name.is_some_and(|name| !name.is_empty())
    }

    pub fn target_required(&self, name: Option<&str>, interactive: bool) -> bool {
        interactive || self.is_dialog() || (name.is_some() && self.takes_named_ref())
    }
}

impl fmt::Display for Role {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

macro_rules! aria_roles {
    ($($variant:ident => $text:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum AriaRole {
            $($variant,)*
        }

        impl AriaRole {
            pub const ALL: &[Self] = &[$(Self::$variant,)*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)*
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

aria_roles! {
    Alert => "alert",
    Alertdialog => "alertdialog",
    Application => "application",
    Article => "article",
    Banner => "banner",
    Blockquote => "blockquote",
    Button => "button",
    Caption => "caption",
    Cell => "cell",
    Checkbox => "checkbox",
    Code => "code",
    Columnheader => "columnheader",
    Combobox => "combobox",
    Complementary => "complementary",
    Contentinfo => "contentinfo",
    Definition => "definition",
    Deletion => "deletion",
    Dialog => "dialog",
    Directory => "directory",
    Document => "document",
    Emphasis => "emphasis",
    Feed => "feed",
    Figure => "figure",
    Form => "form",
    Generic => "generic",
    Grid => "grid",
    Gridcell => "gridcell",
    Group => "group",
    Heading => "heading",
    Img => "img",
    Insertion => "insertion",
    Link => "link",
    List => "list",
    Listbox => "listbox",
    Listitem => "listitem",
    Log => "log",
    Main => "main",
    Mark => "mark",
    Marquee => "marquee",
    Math => "math",
    Meter => "meter",
    Menu => "menu",
    Menubar => "menubar",
    Menuitem => "menuitem",
    Menuitemcheckbox => "menuitemcheckbox",
    Menuitemradio => "menuitemradio",
    Navigation => "navigation",
    None => "none",
    Note => "note",
    Option => "option",
    Paragraph => "paragraph",
    Presentation => "presentation",
    Progressbar => "progressbar",
    Radio => "radio",
    Radiogroup => "radiogroup",
    Region => "region",
    Row => "row",
    Rowgroup => "rowgroup",
    Rowheader => "rowheader",
    Scrollbar => "scrollbar",
    Search => "search",
    Searchbox => "searchbox",
    Separator => "separator",
    Slider => "slider",
    Spinbutton => "spinbutton",
    Status => "status",
    Strong => "strong",
    Subscript => "subscript",
    Superscript => "superscript",
    Switch => "switch",
    Tab => "tab",
    Table => "table",
    Tablist => "tablist",
    Tabpanel => "tabpanel",
    Term => "term",
    Textbox => "textbox",
    Time => "time",
    Timer => "timer",
    Toolbar => "toolbar",
    Tooltip => "tooltip",
    Tree => "tree",
    Treegrid => "treegrid",
    Treeitem => "treeitem",
    Video => "video",
}

impl AriaRole {
    pub fn is_interactive(self) -> bool {
        self.sets().interactive
    }

    pub fn takes_named_ref(self) -> bool {
        self.sets().named_ref
    }

    pub fn is_dialog(self) -> bool {
        self.sets().dialog
    }

    pub fn is_media(self) -> bool {
        self.sets().media
    }

    pub fn labels_a_control(self) -> bool {
        self.sets().label_control
    }

    pub fn carries_a_value(self) -> bool {
        self.sets().value_carrying
    }

    fn sets(self) -> RoleSets {
        const NONE: RoleSets = RoleSets::NONE;
        match self {
            Self::Alertdialog | Self::Dialog => RoleSets {
                dialog: true,
                ..NONE
            },
            Self::Article | Self::Cell | Self::Heading | Self::Listitem => RoleSets {
                named_ref: true,
                ..NONE
            },
            Self::Navigation | Self::Region => RoleSets {
                named_ref: true,
                ..NONE
            },
            Self::Figure | Self::Img | Self::Video => RoleSets {
                named_ref: true,
                media: true,
                ..NONE
            },
            Self::Button | Self::Checkbox | Self::Radio | Self::Switch => RoleSets {
                interactive: true,
                label_control: true,
                ..NONE
            },
            Self::Combobox | Self::Listbox | Self::Searchbox | Self::Slider => RoleSets {
                interactive: true,
                label_control: true,
                value_carrying: true,
                ..NONE
            },
            Self::Spinbutton | Self::Textbox => RoleSets {
                interactive: true,
                label_control: true,
                value_carrying: true,
                ..NONE
            },
            Self::Link | Self::Menuitem | Self::Menuitemcheckbox | Self::Menuitemradio => {
                RoleSets {
                    interactive: true,
                    ..NONE
                }
            }
            Self::Option | Self::Scrollbar | Self::Tab | Self::Treeitem => RoleSets {
                interactive: true,
                ..NONE
            },
            Self::Meter | Self::Progressbar | Self::Status => RoleSets {
                label_control: true,
                ..NONE
            },
            Self::Alert
            | Self::Application
            | Self::Banner
            | Self::Blockquote
            | Self::Caption
            | Self::Code
            | Self::Columnheader
            | Self::Complementary
            | Self::Contentinfo
            | Self::Definition
            | Self::Deletion
            | Self::Directory
            | Self::Document
            | Self::Emphasis
            | Self::Feed
            | Self::Form
            | Self::Generic
            | Self::Grid
            | Self::Gridcell
            | Self::Group
            | Self::Insertion
            | Self::List
            | Self::Log
            | Self::Main
            | Self::Mark
            | Self::Marquee
            | Self::Math
            | Self::Menu
            | Self::Menubar
            | Self::None
            | Self::Note
            | Self::Paragraph
            | Self::Presentation
            | Self::Radiogroup
            | Self::Row
            | Self::Rowgroup
            | Self::Rowheader
            | Self::Search
            | Self::Separator
            | Self::Strong
            | Self::Subscript
            | Self::Superscript
            | Self::Table
            | Self::Tablist
            | Self::Tabpanel
            | Self::Term
            | Self::Time
            | Self::Timer
            | Self::Toolbar
            | Self::Tooltip
            | Self::Tree
            | Self::Treegrid => NONE,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RoleSets {
    interactive: bool,
    named_ref: bool,
    dialog: bool,
    media: bool,
    label_control: bool,
    value_carrying: bool,
}

impl RoleSets {
    const NONE: Self = Self {
        interactive: false,
        named_ref: false,
        dialog: false,
        media: false,
        label_control: false,
        value_carrying: false,
    };
}

impl Role {
    pub(crate) fn frame() -> Self {
        Self("iframe".to_owned())
    }
}
