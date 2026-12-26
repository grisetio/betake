use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::slice2_helpers::{Checks, at_ref, content, items, text, write_fixture};
use crate::clock;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_modals",
    "LiveModalTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_consent_dialog_left_half_done_is_refused_and_frees_the_page",
            a_consent_dialog_left_half_done_is_refused_and_frees_the_page,
        ),
        LiveCaseSpec::new(
            "test_a_consent_dialog_is_left_alone_while_the_consent_handler_works",
            a_consent_dialog_is_left_alone_while_the_consent_handler_works,
        ),
        LiveCaseSpec::new(
            "test_a_delayed_promotion_is_dismissed_before_the_look_and_reported",
            a_delayed_promotion_is_dismissed_before_the_look_and_reported,
        ),
        LiveCaseSpec::new(
            "test_a_promotion_that_opens_while_the_look_settles_is_dismissed",
            a_promotion_that_opens_while_the_look_settles_is_dismissed,
        ),
        LiveCaseSpec::new(
            "test_a_form_modal_is_reported_with_its_refs_and_left_open",
            a_form_modal_is_reported_with_its_refs_and_left_open,
        ),
        LiveCaseSpec::new(
            "test_a_dialog_holding_a_vendor_challenge_frame_stays_open",
            a_dialog_holding_a_vendor_challenge_frame_stays_open,
        ),
        LiveCaseSpec::new(
            "test_the_look_after_a_modal_closes_waits_for_the_page_behind_it",
            the_look_after_a_modal_closes_waits_for_the_page_behind_it,
        ),
        LiveCaseSpec::new(
            "test_a_native_modal_is_named_by_a_timed_out_wait_and_a_covered_click",
            a_native_modal_is_named_by_a_timed_out_wait_and_a_covered_click,
        ),
        LiveCaseSpec::new(
            "test_a_click_behind_a_kept_modal_fails_at_once_and_leaves_it_open",
            a_click_behind_a_kept_modal_fails_at_once_and_leaves_it_open,
        ),
        LiveCaseSpec::new(
            "test_a_click_behind_a_sheet_without_a_close_control_fails_at_once",
            a_click_behind_a_sheet_without_a_close_control_fails_at_once,
        ),
        LiveCaseSpec::new(
            "test_a_declared_modal_without_a_backdrop_lets_a_visible_click_through",
            a_declared_modal_without_a_backdrop_lets_a_visible_click_through,
        ),
        LiveCaseSpec::new(
            "test_a_drag_a_timed_modal_interrupts_reports_that_it_moved_nothing",
            a_drag_a_timed_modal_interrupts_reports_that_it_moved_nothing,
        ),
        LiveCaseSpec::new(
            "test_the_close_a_drag_report_prints_closes_the_promotion",
            the_close_a_drag_report_prints_closes_the_promotion,
        ),
        LiveCaseSpec::new(
            "test_a_ref_inside_a_dismissed_promotion_fails_at_once_and_names_it",
            a_ref_inside_a_dismissed_promotion_fails_at_once_and_names_it,
        ),
    ],
)
.shared_broker()
.weight(78.0);

const COVERED: [&str; 4] = ["Home", "Settings", "View Portfolio", "Add Widget"];
const AT_ONCE_SECONDS: f64 = 5.0;

const EDITOR: &str = r###"<html><head><title>Editor</title><style>body{margin:0;font-family:sans-serif}nav{position:fixed;left:0;top:0;width:150px;display:flex;flex-direction:column}header,main{margin-left:170px;padding:8px}.portal{position:fixed;inset:0;background:rgba(0,0,0,.4);pointer-events:auto}.portal>div{position:fixed;left:30%;top:20%;background:#fff;padding:20px}</style></head><body><div id="app"><nav><a href="#home">Home</a><a href="#settings">Settings</a></nav><header><a href="#view">View Portfolio</a></header><main><button type="button" id="add">Add Widget</button><p id="status">editor ready</p></main></div><script>function released(name,then){const start=()=>{const signal=new Image();signal.onload=then;signal.src='/release?name='+encodeURIComponent(name);};if(document.readyState==='complete'){start();}else{addEventListener('load',start,{once:true});}}const app=document.getElementById('app');const status=document.getElementById('status');document.getElementById('add').addEventListener('click',()=>{status.textContent='widget added';});const release=()=>setTimeout(()=>{app.removeAttribute('aria-hidden');document.body.style.pointerEvents='';},1500);const cover=(role,inner,after)=>setTimeout(()=>{const portal=document.createElement('div');portal.className='portal';portal.innerHTML='<div role="'+role+'" aria-labelledby="title">'+inner+'</div>';document.body.append(portal);app.setAttribute('aria-hidden','true');document.body.style.pointerEvents='none';const close=portal.querySelector('[aria-label=Close]');const remove=()=>{portal.remove();status.textContent='closed';release();};if(close)close.addEventListener('click',remove);if(after)released(after,remove);},__DELAY__);__COVER__</script></body></html>"###;
const PROMO: &str = r###"cover('dialog','<h2 id="title">Fastfolio has a Discord</h2><p>Chat with other creators.</p><a href="#discord">Join Discord</a> <button type="button" aria-label="Close">×</button>');"###;
const WAITLIST: &str = r###"cover('dialog','<h2 id="title">Join the waitlist</h2><label>Email <input type="email"></label> <button type="button">Join</button> <button type="button" aria-label="Close">×</button>');"###;
const INVITE: &str = r###"const invite=document.createElement('button');invite.type='button';invite.textContent='Invite';document.querySelector('header').append(invite);invite.addEventListener('click',()=>cover('dialog','<h2 id="title">Fastfolio has a Discord</h2><p>Chat with other creators.</p><a href="#discord">Join Discord</a> <button type="button" aria-label="Close">×</button>'));"###;
const TICKING: &str = r###"const tick=document.createElement('span');document.body.append(tick);let ticks=0;const ticker=setInterval(()=>{tick.textContent=String(++ticks);},50);setTimeout(()=>clearInterval(ticker),__DELAY__);"###;
const SAVING: &str =
    r###"cover('alertdialog','<h2 id="title">Saving your portfolio</h2>','saving');"###;
const NATIVE: &str = r###"<html><head><title>Native</title></head><body><button type="button" id="add">Add Widget</button><dialog id="signup"><h2>Sign up</h2><form method="dialog"><label>Email <input type="email"></label> <button>Subscribe</button></form></dialog><script>setTimeout(()=>document.getElementById('signup').showModal(),300);</script></body></html>"###;
const TIMED: &str = r###"<html><head><title>Tiles</title><style>body{margin:0;font-family:sans-serif}#grid{display:flex;gap:12px;padding:20px}.tile{width:120px;height:80px;background:#9ad;cursor:grab;user-select:none;display:flex;align-items:center;justify-content:center}#promo{position:fixed;inset:0;background:rgba(0,0,0,.4)}#promo>div{position:fixed;left:30%;top:20%;background:#fff;padding:20px}#promo[hidden]{display:none}</style></head><body><div id="shell"><div id="grid"><div class="tile" data-id="about">About</div><div class="tile" data-id="projects">Projects</div><div class="tile" data-id="contact">Contact</div></div><p id="order">about,projects,contact</p></div><div id="promo" hidden><div role="dialog" aria-modal="true" aria-labelledby="promo-title"><h2 id="promo-title">Join our community</h2><button id="promo-close" type="button">Close</button></div></div><script>const grid=document.getElementById('grid');const shell=document.getElementById('shell');const promo=document.getElementById('promo');let held=null;let shown=false;grid.addEventListener('pointerdown',(event)=>{held=event.target.closest('.tile');if(!shown){shown=true;setTimeout(()=>{promo.hidden=false;shell.inert=true;},0);}});document.addEventListener('pointerup',(event)=>{if(!held||!promo.hidden){held=null;return;}const below=document.elementFromPoint(event.clientX,event.clientY);const over=below&&below.closest('.tile');if(over&&over!==held)grid.insertBefore(held,over);held=null;document.getElementById('order').textContent=[...grid.children].map((tile)=>tile.dataset.id).join(',');});document.getElementById('promo-close').addEventListener('click',()=>{promo.hidden=true;shell.inert=false;});</script></body></html>"###;
const CONSENT: &str = r###"<html><head><meta charset="utf-8"><title>Clinic</title><style>body{margin:0;font-family:sans-serif}.layer{position:fixed;inset:0;background:rgba(0,0,0,.4)}#preferences{z-index:2}#notice{z-index:1}.view{position:fixed;left:20%;top:5%;width:60%;background:#fff;padding:16px}</style></head><body><div id="app"><button type="button" id="book">Prendre rendez-vous</button><p id="status">clinic ready</p></div><div id="preferences" class="layer"><div class="view" role="dialog" aria-modal="true" aria-labelledby="preferences-title"><h2 id="preferences-title">Vos données, vos choix</h2><button type="button" aria-label="fermer et revenir à la vue de gestion de consentement">×</button><div role="radiogroup" aria-label="Mesure d'audience"><span>Mesure d'audience</span> <button type="button" role="radio" aria-checked="false" aria-label="Refuser Mesure d'audience" data-purpose="Mesure d'audience" data-choice="refuse">Refuser</button> <button type="button" role="radio" aria-checked="false" aria-label="Accepter Mesure d'audience" data-purpose="Mesure d'audience" data-choice="accept">Accepter</button></div><div role="radiogroup" aria-label="Personnalisation"><span>Personnalisation</span> <button type="button" role="radio" aria-checked="false" aria-label="Refuser Personnalisation" data-purpose="Personnalisation" data-choice="refuse">Refuser</button> <button type="button" role="radio" aria-checked="false" aria-label="Accepter Personnalisation" data-purpose="Personnalisation" data-choice="accept">Accepter</button></div><div role="radiogroup" aria-label="Publicité"><span>Publicité</span> <button type="button" role="radio" aria-checked="false" aria-label="Refuser Publicité" data-purpose="Publicité" data-choice="refuse">Refuser</button> <button type="button" role="radio" aria-checked="false" aria-label="Accepter Publicité" data-purpose="Publicité" data-choice="accept">Accepter</button></div><button type="button" id="save" disabled>Enregistrer vos préférences et fermer</button></div></div><div id="notice" class="layer"><div class="view" role="dialog" aria-modal="true" aria-label="Gestion du consentement"><h2>Nous respectons votre vie privée</h2><button type="button">En savoir plus: Configurer vos consentements</button> <button type="button" id="reject" aria-label="Refuser: Refuser notre traitement des données et fermer">Refuser</button> <button type="button" id="accept" aria-label="Accepter: Accepter notre traitement des données et fermer">Accepter</button></div></div><script>const app=document.getElementById('app');app.inert=true;const status=document.getElementById('status');const save=document.getElementById('save');const choices=new Map();const finish=(result)=>{document.getElementById('preferences').remove();document.getElementById('notice').remove();app.inert=false;status.textContent='consent '+result;};const choose=(radio)=>{for(const other of radio.parentNode.querySelectorAll('[role=radio]'))other.setAttribute('aria-checked',String(other===radio));choices.set(radio.dataset.purpose,radio.dataset.choice);save.disabled=choices.size<3;};for(const radio of document.querySelectorAll('[role=radio]'))radio.addEventListener('click',()=>choose(radio));choose(document.querySelector('[data-purpose=Publicité][data-choice=refuse]'));save.addEventListener('click',()=>finish([...choices.values()].includes('accept')?'accepted':'refused'));document.getElementById('reject').addEventListener('click',()=>finish('refused'));document.getElementById('accept').addEventListener('click',()=>finish('accepted'));document.getElementById('book').addEventListener('click',()=>{status.textContent='booking opened';});</script></body></html>"###;
const HANDLED_CONSENT: &str = r###"<html><head><meta charset="utf-8"><title>Clinic</title><style>body{margin:0;font-family:sans-serif}.layer{position:fixed;inset:0;background:rgba(0,0,0,.4)}#preferences{z-index:2}#notice{z-index:1}.view{position:fixed;left:20%;top:5%;width:60%;background:#fff;padding:16px}</style></head><body><div id="app"><button type="button" id="book">Prendre rendez-vous</button><p id="status">clinic ready</p><p id="race">no race</p></div><div id="preferences" class="layer"><div class="view" role="dialog" aria-modal="true" aria-labelledby="preferences-title"><h2 id="preferences-title">Vos données, vos choix</h2><button type="button" aria-label="fermer et revenir à la vue de gestion de consentement">×</button><div role="radiogroup" aria-label="Mesure d'audience"><span>Mesure d'audience</span> <button type="button" role="radio" aria-checked="false" aria-label="Refuser Mesure d'audience" data-purpose="Mesure d'audience" data-choice="refuse">Refuser</button> <button type="button" role="radio" aria-checked="false" aria-label="Accepter Mesure d'audience" data-purpose="Mesure d'audience" data-choice="accept">Accepter</button></div><div role="radiogroup" aria-label="Personnalisation"><span>Personnalisation</span> <button type="button" role="radio" aria-checked="false" aria-label="Refuser Personnalisation" data-purpose="Personnalisation" data-choice="refuse">Refuser</button> <button type="button" role="radio" aria-checked="false" aria-label="Accepter Personnalisation" data-purpose="Personnalisation" data-choice="accept">Accepter</button></div><div role="radiogroup" aria-label="Publicité"><span>Publicité</span> <button type="button" role="radio" aria-checked="false" aria-label="Refuser Publicité" data-purpose="Publicité" data-choice="refuse">Refuser</button> <button type="button" role="radio" aria-checked="false" aria-label="Accepter Publicité" data-purpose="Publicité" data-choice="accept">Accepter</button></div><button type="button" id="save" disabled>Enregistrer vos préférences et fermer</button></div></div><div id="notice" class="layer"><div class="view" role="dialog" aria-modal="true" aria-label="Gestion du consentement"><h2>Nous respectons votre vie privée</h2><button type="button">En savoir plus: Configurer vos consentements</button> <button type="button" id="reject" aria-label="Refuser: Refuser notre traitement des données et fermer">Refuser</button> <button type="button" id="accept" aria-label="Accepter: Accepter notre traitement des données et fermer">Accepter</button></div></div><script>const app=document.getElementById('app');app.inert=true;const status=document.getElementById('status');const save=document.getElementById('save');const choices=new Map();const finish=(result)=>{document.getElementById('preferences').remove();document.getElementById('notice').remove();app.inert=false;status.textContent='consent '+result;};const choose=(radio)=>{for(const other of radio.parentNode.querySelectorAll('[role=radio]'))other.setAttribute('aria-checked',String(other===radio));choices.set(radio.dataset.purpose,radio.dataset.choice);save.disabled=choices.size<3;};for(const radio of document.querySelectorAll('[role=radio]'))radio.addEventListener('click',()=>choose(radio));choose(document.querySelector('[data-purpose=Publicité][data-choice=refuse]'));save.addEventListener('click',()=>finish([...choices.values()].includes('accept')?'accepted':'refused'));document.getElementById('reject').addEventListener('click',()=>finish('refused'));document.getElementById('accept').addEventListener('click',()=>finish('accepted'));document.getElementById('book').addEventListener('click',()=>{status.textContent='booking opened';});const handler=document.createElement('div');handler.className='ConsentOMatic-Progress-Dialog-Modal';document.body.append(handler);setTimeout(()=>handler.remove(),4000);document.addEventListener('click',()=>{if(handler.isConnected)document.getElementById('race').textContent='raced the handler';},true);</script></body></html>"###;
const CLOSE_BUTTON: &str = r###"<button id="promo-close" type="button">Close</button>"###;
const SHEET_BUTTONS: &str = r###"<label>Role <input type="text" value="Designer"></label> <button id="promo-close" type="button">Cancel</button> <button type="button">Save</button>"###;

struct Invite<'a> {
    block: &'a str,
    backdrop: bool,
    title: &'a str,
    controls: &'a str,
    after_ms: u64,
    reveal: bool,
}

impl<'a> Invite<'a> {
    const fn new(block: &'a str) -> Self {
        Self {
            block,
            backdrop: true,
            title: "Join our community",
            controls: CLOSE_BUTTON,
            after_ms: 0,
            reveal: true,
        }
    }

    fn page(&self) -> String {
        let mut opens = format!(
            "{}{}",
            if self.reveal {
                "promo.hidden=false;"
            } else {
                ""
            },
            self.block
        );
        if self.after_ms != 0 {
            opens = format!("setTimeout(()=>{{{opens}}},{});", self.after_ms);
        }
        let placed = if self.backdrop {
            "inset:0;background:rgba(0,0,0,.4)"
        } else {
            "right:0;bottom:0"
        };
        let title = self.title;
        let controls = self.controls;
        format!(
            concat!(
                "<html><head><title>Invite</title><style>",
                "#promo{{position:fixed;{placed}}}",
                "#promo>div{{position:fixed;left:30%;top:20%;background:#fff;padding:20px}}",
                "#promo[hidden]{{display:none}}</style></head><body>",
                r#"<div id="shell"><button type="button" id="invite">Invite</button> "#,
                r#"<button type="button" id="add">Add Widget</button>"#,
                r#"<p id="status">editor ready</p></div>"#,
                r#"<div id="promo" hidden><div role="dialog" aria-modal="true" "#,
                r#"aria-labelledby="promo-title"><h2 id="promo-title">{title}</h2>"#,
                "{controls}</div></div>",
                "<script>",
                "const shell=document.getElementById('shell');",
                "const promo=document.getElementById('promo');",
                "document.getElementById('add').addEventListener('click',()=>{{",
                "document.getElementById('status').textContent='widget added';}});",
                "document.getElementById('invite').addEventListener('click',()=>{{",
                "{opens}",
                "}});",
                "document.getElementById('promo-close')?.addEventListener('click',()=>{{",
                "promo.hidden=true;shell.inert=false;}});",
                "</script></body></html>",
            ),
            placed = placed,
            title = title,
            controls = controls,
            opens = opens,
        )
    }
}

fn editor(cover: &str, delay_ms: u64) -> String {
    EDITOR
        .replace("__COVER__", cover)
        .replace("__DELAY__", &delay_ms.to_string())
}

fn open_tab(
    ctx: &mut CaseContext<'_>,
    name: &str,
    source: &str,
    ready: &str,
) -> CaseOutcome<String> {
    ctx.start_broker()?;
    let session = ctx.session_name("agent");
    let url = write_fixture(ctx, name, source)?;
    ctx.session_result(&session, &["tab", "new", &url])?;
    ctx.session_result(&session, &["wait", "--text", ready])?;
    Ok(session)
}

fn listed(look: &Value) -> BTreeMap<String, String> {
    items(&look["refs"])
        .iter()
        .filter_map(|row| match &row["name"] {
            Value::String(name) if !name.is_empty() => Some((name.clone(), text(&row["ref"]))),
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        })
        .collect()
}

fn named<'a>(listed: &'a BTreeMap<String, String>, name: &str) -> CaseOutcome<&'a str> {
    listed
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| CaseError::error("KeyError", name))
}

fn assert_listed(
    ctx: &CaseContext<'_>,
    name: &str,
    listed: &BTreeMap<String, String>,
) -> CaseOutcome {
    if listed.contains_key(name) {
        return Ok(());
    }
    ctx.fail(format!("'{name}' not found in {}", json!(listed)))
}

fn assert_not_listed(
    ctx: &CaseContext<'_>,
    name: &str,
    listed: &BTreeMap<String, String>,
) -> CaseOutcome {
    if !listed.contains_key(name) {
        return Ok(());
    }
    ctx.fail(format!("'{name}' unexpectedly found in {}", json!(listed)))
}

fn a_consent_dialog_left_half_done_is_refused_and_frees_the_page(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(ctx, "consent.html", CONSENT, "Vos données, vos choix")?;

        let read = ctx.session_result(&session, &["read"])?;

        ctx.assert_eq(
            json!([{
                "role": "dialog",
                "name": "Gestion du consentement",
                "consent": "refused",
            }]),
            &read["modal_dismissed"],
        )?;
        ctx.assert_no_key("modal", &read)?;
        ctx.assert_contains("consent refused", &content(&read))?;
        let listed = listed(&ctx.session_result(&session, &["look"])?);
        ctx.session_result(&session, &["click", named(&listed, "Prendre rendez-vous")?])?;
        ctx.session_result(&session, &["wait", "--text", "booking opened"])?;
        ctx.stop_broker()
    })
}

fn a_consent_dialog_is_left_alone_while_the_consent_handler_works(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(
            ctx,
            "handled.html",
            HANDLED_CONSENT,
            "Vos données, vos choix",
        )?;

        let read = ctx.session_result(&session, &["read"])?;

        let read_content = content(&read);
        let [dismissed] = items(&read["modal_dismissed"]) else {
            return Err(CaseError::error(
                "ValueError",
                format!(
                    "expected one dismissed modal in {}",
                    read["modal_dismissed"]
                ),
            ));
        };
        ctx.assert_eq("refused", &dismissed["consent"])?;
        ctx.assert_contains("consent refused", &read_content)?;
        ctx.assert_contains("no race", &read_content)?;
        ctx.stop_broker()
    })
}

fn a_delayed_promotion_is_dismissed_before_the_look_and_reported(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(
            ctx,
            "promo.html",
            &editor(PROMO, 600),
            "Fastfolio has a Discord",
        )?;

        let look = ctx.session_result(&session, &["look"])?;

        ctx.assert_eq(
            json!([{"role": "dialog", "name": "Fastfolio has a Discord"}]),
            &look["modal_dismissed"],
        )?;
        ctx.assert_no_key("modal", &look)?;
        let listed = listed(&look);
        for name in COVERED {
            assert_listed(ctx, name, &listed)?;
        }
        assert_not_listed(ctx, "Join Discord", &listed)?;
        ctx.session_result(&session, &["click", named(&listed, "Add Widget")?])?;
        ctx.session_result(&session, &["wait", "--text", "widget added"])?;
        let plain = ctx.cli(Some(&session), &["look"])?;
        ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
        ctx.assert_not_contains("dismissed", &plain.stdout)?;
        ctx.stop_broker()
    })
}

fn a_promotion_that_opens_while_the_look_settles_is_dismissed(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let page = editor(&format!("{TICKING}{PROMO}"), 1500);
        let session = open_tab(ctx, "late.html", &page, "editor ready")?;

        let look = ctx.session_result(&session, &["look"])?;

        ctx.assert_eq(
            json!([{"role": "dialog", "name": "Fastfolio has a Discord"}]),
            &look["modal_dismissed"],
        )?;
        ctx.assert_no_key("modal", &look)?;
        let listed = listed(&look);
        for name in COVERED {
            assert_listed(ctx, name, &listed)?;
        }
        assert_not_listed(ctx, "Join Discord", &listed)?;
        ctx.stop_broker()
    })
}

fn a_form_modal_is_reported_with_its_refs_and_left_open(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(
            ctx,
            "waitlist.html",
            &editor(WAITLIST, 300),
            "Join the waitlist",
        )?;

        let missed = ctx.session_error(
            &session,
            &["find", "role", "button", "--name", "Add Widget"],
        )?;
        let plain = ctx.cli(
            Some(&session),
            &["find", "role", "button", "--name", "Add Widget"],
        )?;
        let snapshot = ctx.session_result(&session, &["snapshot", "-i"])?;

        ctx.assert_eq("not_found", &missed["code"])?;
        ctx.assert_contains(
            r#"dialog "Join the waitlist" is open and"#,
            &text(&missed["detail"]),
        )?;
        ctx.assert_eq(1, plain.status)?;
        let snapshot_content = content(&snapshot);
        ctx.assert_contains(r#"textbox "Email""#, &snapshot_content)?;
        let snapshot_modal = &snapshot["modal"];
        ctx.assert_eq(
            at_ref(&snapshot_content, r#"button "Close""#)?,
            &snapshot_modal["close"],
        )?;
        ctx.assert_eq("", &plain.stdout)?;
        ctx.assert_contains(
            "no matches: --name matches a whole name or part of one, ignoring case; \
             dialog \"Join the waitlist\" is open",
            &plain.stderr,
        )?;
        ctx.assert_contains("close it with: betake click @e", &plain.stderr)?;

        let closed = ctx.session_result(&session, &["click", &text(&snapshot_modal["close"])])?;

        ctx.assert_eq(
            json!({"role": "dialog", "name": "Join the waitlist"}),
            &closed["modal_closed"],
        )?;
        ctx.assert_no_key("modal", &closed)?;
        let restored: Vec<String> = items(&closed["appeared"])
            .iter()
            .map(|row| text(&row["name"]))
            .collect();
        ctx.assert_true(
            COVERED
                .iter()
                .all(|name| restored.iter().any(|known| known == name)),
            &format!(
                "{} not less than or equal to {}",
                json!(COVERED),
                json!(restored)
            ),
        )?;
        let listed = listed(&ctx.session_result(&session, &["look"])?);
        for name in COVERED {
            assert_listed(ctx, name, &listed)?;
        }
        ctx.stop_broker()
    })
}

fn a_dialog_holding_a_vendor_challenge_frame_stays_open(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let frame_url = write_fixture(
        ctx,
        "puzzle-frame.html",
        r#"<html><body><button type="button">Slide to verify</button></body></html>"#,
    )?
    .replace("127.0.0.1", "static.geetest.com.localhost");
    let controls = format!(
        r#"<iframe data-src="{frame_url}?widget=geetest_v4" width="300" height="120"></iframe>{CLOSE_BUTTON}"#
    );
    let puzzle = Invite {
        title: "Verify you are human",
        controls: &controls,
        after_ms: 1500,
        reveal: false,
        ..Invite::new(
            "const frame=promo.querySelector('iframe');\
             frame.addEventListener('load',()=>{promo.hidden=false;\
             shell.inert=true;},{once:true});frame.src=frame.dataset.src;",
        )
    }
    .page();
    ctx.with_broker(true, |ctx| {
        let session = open_tab(ctx, "puzzle.html", &puzzle, "editor ready")?;
        let listed = listed(&ctx.session_result(&session, &["look"])?);
        ctx.session_result(&session, &["click", named(&listed, "Invite")?])?;
        ctx.session_result(&session, &["wait", "--text", "Verify you are human"])?;

        let look = ctx.session_result(&session, &["look"])?;
        let snapshot = ctx.session_result(&session, &["snapshot", "-i"])?;

        ctx.assert_no_key("modal_dismissed", &look)?;
        ctx.assert_no_key("modal_dismissed", &snapshot)?;
        let look_modal = &look["modal"];
        ctx.assert_eq("Verify you are human", &look_modal["name"])?;
        ctx.assert_has_key("close", look_modal)?;
        let snapshot_content = content(&snapshot);
        ctx.assert_contains(r#"button "Slide to verify""#, &snapshot_content)?;
        let snapshot_modal = &snapshot["modal"];
        ctx.assert_eq("Verify you are human", &snapshot_modal["name"])?;
        ctx.assert_eq(
            at_ref(&snapshot_content, r#"button "Close""#)?,
            &snapshot_modal["close"],
        )?;
        ctx.stop_broker()
    })
}

fn the_look_after_a_modal_closes_waits_for_the_page_behind_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(
            ctx,
            "saving.html",
            &editor(SAVING, 300),
            "Saving your portfolio",
        )?;
        let reported = ctx.session_result(&session, &["read"])?;
        let modal = &reported["modal"];
        ctx.assert_eq(
            json!(["alertdialog", "Saving your portfolio"]),
            json!([modal["role"], modal["name"]]),
        )?;
        ctx.assert_no_key("close", modal)?;
        ctx.pages.release("saving");
        ctx.session_result(&session, &["wait", "--text", "closed"])?;

        let look = ctx.session_result(&session, &["look"])?;

        ctx.assert_no_key("modal", &look)?;
        let listed = listed(&look);
        for name in COVERED {
            assert_listed(ctx, name, &listed)?;
        }
        ctx.stop_broker()
    })
}

fn a_native_modal_is_named_by_a_timed_out_wait_and_a_covered_click(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(ctx, "native.html", NATIVE, "Add Widget")?;
        let add = at_ref(
            &content(&ctx.session_result(&session, &["snapshot", "-i"])?),
            "Add Widget",
        )?;
        ctx.session_result(&session, &["wait", "--text", "Sign up"])?;

        let timed_out = ctx.session_error(
            &session,
            &["wait", "--text", "widget added", "--timeout", "3s"],
        )?;
        let covered = ctx.session_error(&session, &["click", &add, "--timeout", "20s"])?;

        ctx.assert_eq("wait_timeout", &timed_out["code"])?;
        ctx.assert_contains(r#"dialog "Sign up" is open"#, &text(&timed_out["detail"]))?;
        ctx.assert_eq("covered_by_modal", &covered["code"])?;
        ctx.assert_eq(
            format!(
                "{add} is covered by the modal: dialog \"Sign up\" is open and \
                 1 control behind it is inert; it has no close control"
            ),
            &covered["detail"],
        )?;
        ctx.stop_broker()
    })
}

fn a_click_behind_a_kept_modal_fails_at_once_and_leaves_it_open(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let pages = [
        (
            "pointerless.html",
            editor(INVITE, 0),
            "Fastfolio has a Discord",
        ),
        (
            "inert.html",
            Invite::new("shell.inert=true;").page(),
            "Join our community",
        ),
        ("overlay.html", Invite::new("").page(), "Join our community"),
    ];
    ctx.with_broker(true, |ctx| {
        let session = open_tab(ctx, "blank.html", "<p>ready</p>", "ready")?;
        for (name, source, title) in &pages {
            ctx.subtest(&format!("page={name}"), |ctx| {
                let url = write_fixture(ctx, name, source)?;
                ctx.session_result(&session, &["tab", "new", &url])?;
                ctx.session_result(&session, &["wait", "--text", "editor ready"])?;
                let listed = listed(&ctx.session_result(&session, &["look"])?);
                let opened = ctx.session_result(&session, &["click", named(&listed, "Invite")?])?;
                let modal = &opened["modal"];
                ctx.assert_eq(*title, &modal["name"])?;

                let started = clock::now();
                let error = ctx.session_error(
                    &session,
                    &["click", named(&listed, "Add Widget")?, "--timeout", "20s"],
                )?;
                let elapsed = clock::seconds_since(started);

                ctx.assert_eq("covered_by_modal", &error["code"])?;
                ctx.assert_less(elapsed, AT_ONCE_SECONDS, "")?;
                let detail = text(&error["detail"]);
                ctx.assert_contains(&format!("dialog \"{title}\" is open"), &detail)?;
                ctx.assert_contains(
                    &format!("close it with: betake click {}", text(&modal["close"])),
                    &detail,
                )?;
                let look = ctx.session_result(&session, &["look"])?;
                ctx.assert_no_key("modal_dismissed", &look)?;
                ctx.assert_eq(*title, &look["modal"]["name"])?;
                ctx.assert_not_contains(
                    "widget added",
                    &ctx.session_result(&session, &["read"])?.to_string(),
                )
            });
        }
        ctx.stop_broker()
    })
}

fn covered_without_close(detail: &str, reference: &str) -> bool {
    let Some(rest) = detail.strip_prefix(&format!(
        "{reference} is covered by the modal: dialog \"Experience\" is open and "
    )) else {
        return false;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let tail = rest.get(digits..).unwrap_or_default();
    let tail = tail.strip_suffix('\n').unwrap_or(tail);
    digits > 0 && tail == " controls behind it are inert; it has no close control"
}

fn a_click_behind_a_sheet_without_a_close_control_fails_at_once(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let sheet = Invite {
        title: "Experience",
        controls: SHEET_BUTTONS,
        ..Invite::new("shell.inert=true;")
    }
    .page();
    ctx.with_broker(true, |ctx| {
        let session = open_tab(ctx, "sheet.html", &sheet, "editor ready")?;
        let listed = listed(&ctx.session_result(&session, &["look"])?);
        let opened = ctx.session_result(&session, &["click", named(&listed, "Invite")?])?;
        let modal = &opened["modal"];
        ctx.assert_eq("Experience", &modal["name"])?;
        ctx.assert_no_key("close", modal)?;

        let started = clock::now();
        let add = named(&listed, "Add Widget")?;
        let error = ctx.session_error(&session, &["click", add, "--timeout", "20s"])?;
        let elapsed = clock::seconds_since(started);

        ctx.assert_eq("covered_by_modal", &error["code"])?;
        ctx.assert_less(elapsed, AT_ONCE_SECONDS, "")?;
        let detail = text(&error["detail"]);
        ctx.assert_true(
            covered_without_close(&detail, add),
            &format!("Regex didn't match: {}", json!(detail)),
        )?;
        let look = ctx.session_result(&session, &["look"])?;
        ctx.assert_no_key("modal_dismissed", &look)?;
        ctx.assert_eq("Experience", &look["modal"]["name"])?;
        ctx.assert_not_contains(
            "widget added",
            &ctx.session_result(&session, &["read"])?.to_string(),
        )?;
        ctx.stop_broker()
    })
}

fn a_declared_modal_without_a_backdrop_lets_a_visible_click_through(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let corner = Invite {
            backdrop: false,
            ..Invite::new("")
        }
        .page();
        let session = open_tab(ctx, "corner.html", &corner, "editor ready")?;
        let listed = listed(&ctx.session_result(&session, &["look"])?);
        let opened = ctx.session_result(&session, &["click", named(&listed, "Invite")?])?;
        ctx.assert_eq("Join our community", &opened["modal"]["name"])?;

        ctx.session_result(&session, &["click", named(&listed, "Add Widget")?])?;

        ctx.session_result(&session, &["wait", "--text", "widget added"])?;
        ctx.stop_broker()
    })
}

fn a_drag_a_timed_modal_interrupts_reports_that_it_moved_nothing(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(ctx, "timed.html", TIMED, "about,projects,contact")?;
        let listed = listed(&ctx.session_result(&session, &["look"])?);

        let interrupted = ctx.session_result(
            &session,
            &["drag", named(&listed, "Contact")?, named(&listed, "About")?],
        )?;

        ctx.assert_is(true, &interrupted["no_effect"])?;
        ctx.assert_no_key("moved", &interrupted)?;
        ctx.assert_eq("Join our community", &interrupted["modal"]["name"])?;
        let plain = ctx.cli(Some(&session), &["look"])?;
        ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
        ctx.assert_contains(r#"dismissed dialog "Join our community""#, &plain.stdout)?;
        ctx.session_result(&session, &["wait", "--text", "about,projects,contact"])?;
        let listed = self::listed(&ctx.session_result(&session, &["look"])?);
        let moved = ctx.session_result(
            &session,
            &["drag", named(&listed, "Contact")?, named(&listed, "About")?],
        )?;
        ctx.assert_has_key("moved", &moved)?;
        ctx.assert_no_key("no_effect", &moved)?;
        ctx.session_result(&session, &["wait", "--text", "contact,about,projects"])?;
        ctx.stop_broker()
    })
}

fn close_of(ctx: &CaseContext<'_>, interrupted: &Value) -> CaseOutcome<String> {
    match &interrupted["modal"]["close"] {
        Value::String(close) => Ok(close.clone()),
        other @ (Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::Array(_)
        | Value::Object(_)) => ctx.fail(format!("{other} is not an instance of str")),
    }
}

fn the_close_a_drag_report_prints_closes_the_promotion(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(ctx, "timed.html", TIMED, "about,projects,contact")?;
        let listed = listed(&ctx.session_result(&session, &["look"])?);
        let interrupted = ctx.session_result(
            &session,
            &["drag", named(&listed, "Contact")?, named(&listed, "About")?],
        )?;
        let close = close_of(ctx, &interrupted)?;

        let started = clock::now();
        let closing = ctx.cli(Some(&session), &["click", &close])?;
        let closed = ctx.session_result(&session, &["look"])?;
        let elapsed = clock::seconds_since(started);

        ctx.assert_eq_msg(0, closing.status, &closing.stderr)?;
        ctx.assert_less(elapsed, AT_ONCE_SECONDS, "")?;
        ctx.assert_contains(r#"dialog "Join our community" closed"#, &closing.stdout)?;
        ctx.assert_not_contains("dismissed", &closing.stdout)?;
        ctx.assert_no_key("modal", &closed)?;
        ctx.assert_no_key("modal_dismissed", &closed)?;
        let moved = ctx.session_result(
            &session,
            &["drag", named(&listed, "Contact")?, named(&listed, "About")?],
        )?;
        ctx.assert_has_key("moved", &moved)?;
        ctx.session_result(&session, &["wait", "--text", "contact,about,projects"])?;
        ctx.stop_broker()
    })
}

fn a_ref_inside_a_dismissed_promotion_fails_at_once_and_names_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_tab(ctx, "timed.html", TIMED, "about,projects,contact")?;
        let listed = listed(&ctx.session_result(&session, &["look"])?);
        let interrupted = ctx.session_result(
            &session,
            &["drag", named(&listed, "Contact")?, named(&listed, "About")?],
        )?;
        let close = close_of(ctx, &interrupted)?;
        let look = ctx.session_result(&session, &["look"])?;
        ctx.assert_eq(
            json!([{"role": "dialog", "name": "Join our community"}]),
            &look["modal_dismissed"],
        )?;

        let started = clock::now();
        let error = ctx.session_error(&session, &["click", &close, "--timeout", "20s"])?;
        let elapsed = clock::seconds_since(started);

        ctx.assert_eq("stale_ref", &error["code"])?;
        ctx.assert_less(elapsed, AT_ONCE_SECONDS, "")?;
        ctx.assert_eq(
            "ref is stale: betake dismissed dialog \"Join our community\", which held it",
            &error["detail"],
        )?;
        ctx.stop_broker()
    })
}

#[cfg(test)]
mod tests {
    use super::{Invite, covered_without_close};

    #[test]
    fn an_invite_page_opens_its_block_after_the_asked_delay() {
        let page = Invite {
            after_ms: 1500,
            reveal: false,
            ..Invite::new("go();")
        }
        .page();
        assert!(page.contains("addEventListener('click',()=>{setTimeout(()=>{go();},1500);});"));
        assert!(page.contains("#promo{position:fixed;inset:0;background:rgba(0,0,0,.4)}"));
        let corner = Invite {
            backdrop: false,
            ..Invite::new("")
        }
        .page();
        assert!(corner.contains("#promo{position:fixed;right:0;bottom:0}"));
        assert!(corner.contains("()=>{promo.hidden=false;});"));
    }

    #[test]
    fn a_covered_detail_names_a_count_of_inert_controls() {
        let detail = "@e5 is covered by the modal: dialog \"Experience\" is open and 3 controls behind it are inert; it has no close control";
        assert!(covered_without_close(detail, "@e5"));
        assert!(!covered_without_close(detail, "@e6"));
        assert!(!covered_without_close(&detail.replace(" 3 ", " "), "@e5"));
    }
}
