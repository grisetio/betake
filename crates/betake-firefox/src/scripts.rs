macro_rules! scripts {
    ($($name:ident)*) => {
        $(
            pub const $name: &str = include_str!(concat!(
                "../../../fixtures/firefox/scripts/",
                stringify!($name),
                ".js"
            ));
        )*

        pub const ALL: &[(&str, &str)] = &[$((stringify!($name), $name)),*];
    };
}

scripts! {
    ATTRIBUTE_SCRIPT
    BEHIND_DIALOG_SCRIPT
    BOX_SOURCE
    CANVAS_SOURCE
    CLICKABLES_SCRIPT
    CLICKABLES_SOURCE
    CLICKABLE_DETAILS_SCRIPT
    CONNECTED_SOURCE
    CONSENT_HANDLER_BUSY_SOURCE
    EMBEDDED_DATA_SCRIPT
    FIELD_CONTEXT_SCRIPT
    FRAME_BOXES_SOURCE
    FRAME_ORIGIN_SOURCE
    GEOMETRY_SCRIPT
    INERTNESS_SCRIPT
    INPUT_TYPE_SCRIPT
    LINK_URL_SCRIPT
    LIVE_SOURCE
    LOAD_MEDIA_SCRIPT
    LOOK_SETTLE_SCRIPT
    MEDIA_SCRIPT
    NEAR_ANIMATIONS_SCRIPT
    OBSERVE_SOURCE
    PAGE_SIGNALS_SOURCE
    RENDERED_BODY_SOURCE
    RENDERED_ELEMENT_SOURCE
    RENDERED_PARTS_SCRIPT
    ROW_TEXT_SCRIPT
    SAME_ELEMENTS_SCRIPT
    SAME_ELEMENT_SCRIPT
    SAVEABLE_MEDIA_SCRIPT
    SCALE_SOURCE
    SCROLL_SCRIPT
    SETTLE_SCRIPT
    SHOWN_FRAMES_SOURCE
    UNCOVERED_SCRIPT
    VALUE_SCRIPT
    VIEWPORT_SCRIPT
    VISIBILITY_SCRIPT
}
