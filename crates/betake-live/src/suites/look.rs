use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};

use crate::harness::{LookedRef, looked_refs};
use crate::image::RgbImage;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice3_helpers::{
    assert_above, assert_almost, assert_at_most, assert_below, fixture_page, text,
};

const STUDIO: &str = concat!(
    "<html><head><title>Studio</title><style>",
    "body{margin:0;font-family:sans-serif}",
    "#save{position:absolute;left:20px;top:20px;width:120px;height:40px}",
    "#hidden{position:absolute;left:200px;top:20px;width:120px;height:40px}",
    "#cover{position:absolute;left:190px;top:10px;width:150px;height:60px;",
    "background:#333}",
    "#swatch{position:absolute;left:0;top:40vh;width:100vw;height:20vh}",
    "#far{position:absolute;left:20px;top:4000px}",
    "</style></head><body>",
    r#"<button id="save" type="button">Save</button>"#,
    r#"<button id="hidden" type="button">Hidden</button><div id="cover"></div>"#,
    r#"<canvas id="swatch" width="200" height="100"></canvas>"#,
    r##"<a id="far" href="#end">Far away</a>"##,
    r#"<p id="status" style="position:absolute;left:20px;top:80px">idle</p>"#,
    "<script>",
    "const swatch=document.getElementById('swatch').getContext('2d');",
    "swatch.fillStyle='#d01010';swatch.fillRect(0,0,200,100);",
    "document.getElementById('save').addEventListener('click',()=>{",
    "document.getElementById('status').textContent='saved';});",
    "</script></body></html>",
);

const BUILDER: &str = concat!(
    "<html><head><title>Builder</title><style>",
    "body{margin:0;font-family:sans-serif}",
    ".trim{border:2px solid #ccc;margin:8px;padding:12px;width:200px;cursor:pointer}",
    ".trim input{display:none}",
    ".swatch{display:inline-block;width:36px;height:36px;margin:8px;",
    "border-radius:50%;cursor:pointer}",
    ".tile{width:160px;height:60px;margin:8px;background:#9ad;cursor:grab;",
    "display:flex;align-items:center;justify-content:center}",
    ".tile button{all:unset;pointer-events:none}",
    "</style></head><body>",
    r#"<label class="trim"><input type="radio" name="trim" value="standard">"#,
    "Standard</label>",
    r#"<label class="trim"><input type="radio" name="trim" value="long">"#,
    "Long range</label>",
    r##"<div><div class="swatch" style="background:#c22"></div>"##,
    r##"<div class="swatch" style="background:#22c"></div></div>"##,
    r#"<div class="tile"><button type="button" disabled>About me</button></div>"#,
    r#"<p id="status">idle</p>"#,
    "<script>",
    "const status=document.getElementById('status');",
    "const swatches=document.querySelectorAll('.swatch');",
    "swatches[0].addEventListener('click',()=>{status.textContent='red';});",
    "swatches[1].addEventListener('click',()=>{status.textContent='blue';});",
    "document.querySelector('.tile').addEventListener('click',()=>{",
    "status.textContent='tile';});",
    "document.querySelectorAll('input').forEach((input)=>input.addEventListener(",
    "'change',()=>{status.textContent=input.value;}));",
    "</script></body></html>",
);

const CHOICES: &str = concat!(
    "<html><head><title>Choices</title><style>",
    "body{margin:0;font-family:sans-serif}",
    ".hidden-choice{position:absolute;width:1px;height:1px;overflow:hidden;",
    "clip:rect(0 0 0 0)}",
    ".card{display:block;border:2px solid #ccc;margin:8px;padding:16px;width:220px}",
    "</style></head><body>",
    r#"<input class="hidden-choice" type="radio" name="trim" id="standard" "#,
    r#"value="standard">"#,
    r#"<input class="hidden-choice" type="radio" name="trim" id="long" value="long">"#,
    r#"<label class="card" for="standard">Standard</label>"#,
    r#"<label class="card" for="long">Long range</label>"#,
    r#"<p id="status">idle</p>"#,
    "<script>",
    "document.querySelectorAll('input').forEach((input)=>input.addEventListener(",
    "'change',()=>{document.getElementById('status').textContent=",
    "'chose '+input.value;}));",
    "</script></body></html>",
);

const COMPONENTS: &str = concat!(
    "<html><head><title>Components</title><style>",
    "body{margin:0;font-family:sans-serif}",
    ".swatch{width:60px;height:36px;margin:8px;background:#22c;cursor:pointer}",
    "</style></head><body>",
    r#"<div id="temperature"></div>"#,
    r#"<div id="panel"><button type="button">Toggle</button></div>"#,
    r#"<div id="palette"><div class="swatch"></div></div>"#,
    r#"<p id="status">idle</p>"#,
    "<script>",
    "const status=document.getElementById('status');",
    "const attach=(id,html)=>{const root=document.getElementById(id)",
    ".attachShadow({mode:'open'});root.innerHTML=html;return root;};",
    r#"attach('temperature','<div tabindex="0" style="cursor:pointer;"#,
    r#"margin:8px;padding:16px;border:1px solid #999;width:200px">"#,
    "Temperature</div>').firstElementChild.addEventListener('click',()=>{",
    "status.textContent='temperature';});",
    r#"attach('panel','<div style="cursor:pointer;margin:8px;padding:16px;"#,
    r#"border:1px solid #999;width:200px"><slot></slot></div>');"#,
    r#"attach('palette','<div style="margin:8px"><slot></slot></div>');"#,
    "document.querySelector('#panel button').addEventListener('click',()=>{",
    "status.textContent='toggled';});",
    "document.querySelector('.swatch').addEventListener('click',()=>{",
    "status.textContent='blue';});",
    "</script></body></html>",
);

const TILE_TOOLS: &str = concat!(
    "<html><head><title>Tile tools</title><style>",
    "body{margin:0;font-family:sans-serif}#grid{display:flex;gap:4px;padding:20px}",
    ".tile{width:300px;height:120px;background:#9ad;cursor:grab}",
    ".tool{display:inline-block;margin:8px;padding:6px;background:#fff}",
    r#"</style></head><body><div id="grid">"#,
    r#"<div class="tile" aria-label="Experiments tile">"#,
    r#"<div class="tool" onclick="choose('pinned')">Pin</div>"#,
    r#"<div class="tool" onclick="choose('hidden')">Hide</div></div>"#,
    r#"<div class="tile" aria-label="Contact tile"></div>"#,
    r#"</div><p id="status">idle</p>"#,
    "<script>const choose=(word)=>{",
    "document.getElementById('status').textContent=word;};</script>",
    "</body></html>",
);

const FADING: &str = concat!(
    "<html><head><title>Fading</title><style>body{margin:0}",
    "#panel{position:absolute;left:0;top:60px;width:100vw;height:300px;",
    "background:#d01010;transition:opacity 600ms linear}",
    "#panel.closing{opacity:0}</style></head><body>",
    r#"<button id="close" type="button">Close panel</button><div id="panel"></div>"#,
    "<script>",
    "const panel=document.getElementById('panel');",
    "document.getElementById('close').addEventListener('click',()=>{",
    "panel.classList.add('closing');",
    "panel.addEventListener('transitionend',()=>panel.remove(),{once:true});});",
    "</script></body></html>",
);

const EDGES: &str = concat!(
    "<html><head><title>Edges</title><style>",
    "body{margin:0;height:4000px;font-family:sans-serif}",
    ".tile{position:absolute;left:300px;width:160px;height:90px;background:#9ad;",
    "cursor:grab}#upper{top:960px}#lower{top:calc(1000px + 100vh - 40px)}",
    "#beyond{top:calc(1000px + 100vh + 100px)}",
    r#"</style></head><body><div class="tile" id="upper">Upper</div>"#,
    r#"<div class="tile" id="lower">Lower</div>"#,
    r#"<div class="tile" id="beyond">Beyond</div>"#,
    "<script>scrollTo(0,1000);</script></body></html>",
);

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_look",
    "LiveLookTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_look_marks_only_uncovered_controls_in_view_and_shows_canvas_pixels",
            look_marks_only_uncovered_controls_in_view_and_shows_canvas_pixels,
        ),
        LiveCaseSpec::new(
            "test_look_gives_refs_to_clickable_elements_the_page_leaves_unnamed",
            look_gives_refs_to_clickable_elements_the_page_leaves_unnamed,
        ),
        LiveCaseSpec::new(
            "test_look_gives_refs_to_the_visible_labels_of_hidden_choices",
            look_gives_refs_to_the_visible_labels_of_hidden_choices,
        ),
        LiveCaseSpec::new(
            "test_look_gives_refs_to_clickable_elements_inside_open_shadow_roots",
            look_gives_refs_to_clickable_elements_inside_open_shadow_roots,
        ),
        LiveCaseSpec::new(
            "test_a_refs_look_keeps_its_ref_and_lists_only_controls_inside_it",
            a_refs_look_keeps_its_ref_and_lists_only_controls_inside_it,
        ),
        LiveCaseSpec::new(
            "test_elements_keep_their_refs_across_page_and_ref_looks",
            elements_keep_their_refs_across_page_and_ref_looks,
        ),
        LiveCaseSpec::new(
            "test_look_lists_clickables_cut_by_the_viewport_edges_and_not_those_beyond",
            look_lists_clickables_cut_by_the_viewport_edges_and_not_those_beyond,
        ),
        LiveCaseSpec::new(
            "test_look_waits_for_a_closing_panel_to_finish",
            look_waits_for_a_closing_panel_to_finish,
        ),
    ],
)
.weight(25.0)
.shared_broker();

fn shown_name(entry: &LookedRef) -> String {
    entry.name.clone().unwrap_or_else(|| "None".to_owned())
}

fn listed_by_name(looked: &Value) -> CaseOutcome<BTreeMap<String, LookedRef>> {
    Ok(looked_refs(looked)?
        .into_iter()
        .map(|entry| (shown_name(&entry), entry))
        .collect())
}

fn refs_and_names(looked: &Value) -> CaseOutcome<Vec<(String, Option<String>)>> {
    Ok(looked_refs(looked)?
        .into_iter()
        .map(|entry| (entry.r#ref, entry.name))
        .collect())
}

fn tile_ref(looked: &Value) -> CaseOutcome<String> {
    looked_refs(looked)?
        .into_iter()
        .find(|entry| entry.name.as_deref() == Some("Experiments tile"))
        .map(|entry| entry.r#ref)
        .ok_or_else(|| CaseError::error("StopIteration", "no Experiments tile"))
}

fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .or_else(|| text(value).parse().ok())
        .unwrap_or(f64::NAN)
}

fn integer(value: i64) -> f64 {
    i32::try_from(value).map_or(f64::NAN, f64::from)
}

fn with_page(
    ctx: &mut CaseContext<'_>,
    name: &str,
    source: &str,
    body: impl FnOnce(&mut CaseContext<'_>, &str) -> CaseOutcome,
) -> CaseOutcome {
    let url = fixture_page(ctx, name, source.as_bytes())?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        body(ctx, &session)
    })
}

fn click_and_see(
    ctx: &CaseContext<'_>,
    session: &str,
    reference: &str,
    shown: &str,
) -> CaseOutcome {
    ctx.session_result(session, &["click", reference])?;
    ctx.session_result(session, &["wait", "--text", shown])?;
    Ok(())
}

fn click_refused(ctx: &CaseContext<'_>, session: &str, reference: &str) -> CaseOutcome {
    ctx.assert_eq(
        "not_found",
        &ctx.session_error(session, &["click", reference])?["code"],
    )
}

fn look_marks_only_uncovered_controls_in_view_and_shows_canvas_pixels(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_page(ctx, "studio.html", STUDIO, |ctx, session| {
        let result = ctx.session_result(session, &["look"])?;
        let image = RgbImage::open(Path::new(&text(&result["path"])))?;
        let width = result["width"]
            .as_u64()
            .and_then(|each| u32::try_from(each).ok());
        let height = result["height"]
            .as_u64()
            .and_then(|each| u32::try_from(each).ok());
        let (Some(width), Some(height)) = (width, height) else {
            return ctx.fail(format!("the look has no size: {result}"));
        };

        ctx.assert_eq([width, height], [image.width(), image.height()])?;
        assert_at_most(ctx, f64::from(width.max(height)), 1280.0, "")?;
        let (red, green, blue) = image.pixel(width / 2, height / 2)?;
        assert_above(ctx, f64::from(red), 180.0, "")?;
        assert_below(ctx, f64::from(green.max(blue)), 60.0, "")?;

        click_and_see(ctx, session, "@e1", "saved")?;
        click_refused(ctx, session, "@e2")?;

        let scoped = ctx.session_result(session, &["look", "@e1"])?;
        ctx.assert_eq(
            json!([480, 160]),
            json!([scoped["width"], scoped["height"]]),
        )?;
        ctx.assert_true(Path::new(&text(&scoped["path"])).is_file(), "")
    })
}

fn look_gives_refs_to_clickable_elements_the_page_leaves_unnamed(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_page(ctx, "builder.html", BUILDER, |ctx, session| {
        ctx.session_result(session, &["look"])?;

        click_and_see(ctx, session, "@e2", "long")?;
        click_and_see(ctx, session, "@e4", "blue")?;
        click_and_see(ctx, session, "@e5", "tile")?;
        click_refused(ctx, session, "@e6")
    })
}

fn look_gives_refs_to_the_visible_labels_of_hidden_choices(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_page(ctx, "choices.html", CHOICES, |ctx, session| {
        ctx.session_result(session, &["look"])?;

        click_and_see(ctx, session, "@e2", "chose long")?;
        click_refused(ctx, session, "@e3")
    })
}

fn look_gives_refs_to_clickable_elements_inside_open_shadow_roots(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_page(ctx, "components.html", COMPONENTS, |ctx, session| {
        ctx.session_result(session, &["look"])?;

        click_and_see(ctx, session, "@e2", "temperature")?;
        click_and_see(ctx, session, "@e3", "blue")?;
        click_and_see(ctx, session, "@e1", "toggled")?;
        click_refused(ctx, session, "@e4")
    })
}

fn a_refs_look_keeps_its_ref_and_lists_only_controls_inside_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut seen = None;
    with_page(ctx, "tile-tools.html", TILE_TOOLS, |ctx, session| {
        let page = ctx.session_result(session, &["look"])?;
        let tile = tile_ref(&page)?;

        let scoped = ctx.session_result(session, &["look", &tile])?;
        let listed = listed_by_name(&scoped)?;
        let hide = listed
            .get("Hide")
            .map(|entry| entry.r#ref.clone())
            .ok_or_else(|| CaseError::error("KeyError", "'Hide'"))?;
        click_and_see(ctx, session, &hide, "hidden")?;
        seen = Some((tile, scoped, listed));
        Ok(())
    })?;
    let Some((tile, scoped, listed)) = seen else {
        return ctx.fail("the tile was never looked at");
    };

    ctx.assert_eq(
        BTreeSet::from(["Experiments tile", "Pin", "Hide"]),
        listed.keys().map(String::as_str).collect::<BTreeSet<_>>(),
    )?;
    let entry = listed
        .get("Experiments tile")
        .ok_or_else(|| CaseError::error("KeyError", "'Experiments tile'"))?;
    ctx.assert_eq(
        json!({"ref": tile, "box": [0, 0, scoped["width"], scoped["height"]]}),
        json!({"ref": entry.r#ref, "box": entry.r#box}),
    )
}

fn elements_keep_their_refs_across_page_and_ref_looks(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut seen = None;
    with_page(ctx, "tile-tools.html", TILE_TOOLS, |ctx, session| {
        let first = ctx.session_result(session, &["look"])?;
        let second = ctx.session_result(session, &["look"])?;
        let tile = tile_ref(&first)?;
        let scoped = ctx.session_result(session, &["look", &tile])?;
        let again = ctx.session_result(session, &["look", &tile])?;
        seen = Some((first, second, scoped, again));
        Ok(())
    })?;
    let Some((first, second, scoped, again)) = seen else {
        return ctx.fail("the page was never looked at");
    };

    ctx.assert_eq(refs_and_names(&first)?, refs_and_names(&second)?)?;
    ctx.assert_eq(refs_and_names(&scoped)?, refs_and_names(&again)?)
}

fn look_lists_clickables_cut_by_the_viewport_edges_and_not_those_beyond(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut seen = None;
    with_page(ctx, "edges.html", EDGES, |ctx, session| {
        seen = Some(ctx.session_result(session, &["look"])?);
        Ok(())
    })?;
    let Some(looked) = seen else {
        return ctx.fail("the page was never looked at");
    };

    let zoom = number(&looked["zoom"]);
    let listed = listed_by_name(&looked)?;
    ctx.assert_eq(
        BTreeSet::from(["Lower", "Upper"]),
        listed.keys().map(String::as_str).collect::<BTreeSet<_>>(),
    )?;
    ctx.assert_eq(
        BTreeSet::from(["clickable"]),
        listed
            .values()
            .map(|entry| entry.role.as_str())
            .collect::<BTreeSet<_>>(),
    )?;
    let boxed = |name: &str| -> CaseOutcome<[i64; 4]> {
        match listed.get(name).map(|entry| entry.r#box.as_slice()) {
            Some(&[x, y, width, height]) => Ok([x, y, width, height]),
            Some(_) | None => Err(CaseError::error("ValueError", format!("no box for {name}"))),
        }
    };
    let [_, upper_y, _, upper_height] = boxed("Upper")?;
    let [_, lower_y, _, lower_height] = boxed("Lower")?;
    ctx.assert_eq(0, upper_y)?;
    assert_almost(ctx, 50.0 * zoom, integer(upper_height), 2.0, "")?;
    assert_almost(
        ctx,
        number(&looked["height"]),
        integer(lower_y + lower_height),
        1.0,
        "",
    )?;
    assert_almost(ctx, 40.0 * zoom, integer(lower_height), 2.0, "")
}

fn look_waits_for_a_closing_panel_to_finish(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut seen = None;
    with_page(ctx, "fading.html", FADING, |ctx, session| {
        ctx.session_result(session, &["read"])?;
        ctx.session_result(session, &["click", "@e1"])?;

        let result = ctx.session_result(session, &["look"])?;
        seen = Some(RgbImage::open(Path::new(&text(&result["path"])))?.pixel(400, 200)?);
        Ok(())
    })?;
    let Some(pixel) = seen else {
        return ctx.fail("the panel was never looked at");
    };

    ctx.assert_eq([255, 255, 255], [pixel.0, pixel.1, pixel.2])
}
