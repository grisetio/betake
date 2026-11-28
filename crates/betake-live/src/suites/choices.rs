use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::slice2_helpers::{content, field, items, text, write_fixture};
use crate::harness::snapshot_ref;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_choices",
    "LiveChoiceTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_visually_hidden_native_choices_get_exact_targets",
            visually_hidden_native_choices_get_exact_targets,
        ),
        LiveCaseSpec::new(
            "test_select_reaches_the_named_option_whatever_label_it_shares",
            select_reaches_the_named_option_whatever_label_it_shares,
        )
        .quarantined(&[Quarantine {
            issue: 573,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_label_presses_never_follow_a_link_inside_the_label",
            label_presses_never_follow_a_link_inside_the_label,
        ),
        LiveCaseSpec::new(
            "test_radios_named_by_their_content_keep_the_browser_name",
            radios_named_by_their_content_keep_the_browser_name,
        ),
    ],
)
.shared_broker()
.weight(210.0);

const LABEL_PRESSES: usize = 200;
const ROOMS: [&str; 4] = [
    "harbor-single",
    "harbor-double",
    "garden-single",
    "garden-double",
];
const DOUBLES: [&str; 2] = ["harbor-double", "garden-double"];
const FLOORS: u32 = 120;
const NAMES: [(&str, &str); 8] = [
    ("legroom", r#"checkbox "Extra legroom""#),
    ("meal", r#"checkbox "Hot meal""#),
    ("bag", r#"checkbox "Second bag""#),
    ("lounge", r#"checkbox "Lounge access""#),
    ("terms", r#"checkbox "I accept the terms""#),
    ("trim-rwd", r#"radio "Propulsion 306 €""#),
    ("trim-lr", r#"radio "Grande Autonomie 462 €""#),
    ("trim-perf", r#"radio "Performance 829 €""#),
];

const STYLED_CHOICES: &str = r###"<html><head><meta charset="utf-8"><title>Choices</title><style>.zero{position:absolute;opacity:0;width:0;height:0;margin:0}.nopointer{position:absolute;opacity:0;pointer-events:none}.under{position:absolute;opacity:0;z-index:-1}.sronly{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0,0,0,0);margin:-1px;border:0;padding:0}.box{display:inline-block;width:16px;height:16px;border:1px solid #333}.card{display:block;border:1px solid #999;padding:8px;margin:4px;cursor:pointer}</style></head><body><fieldset><legend>Fees</legend><label><input type="checkbox" class="zero" name="legroom"><span class="box"></span> Extra legroom</label><label><input type="checkbox" class="nopointer" name="meal"><span class="box"></span> Hot meal</label><label><input type="checkbox" class="under" name="bag"><span class="box"></span> Second bag</label><label><input type="checkbox" class="sronly" name="lounge"><span class="box"></span> Lounge access</label><input type="checkbox" id="terms" class="zero" name="terms"><label for="terms"><span class="box"></span> I accept the <a href="#terms-text">terms</a></label></fieldset><fieldset><legend>Trim</legend><label class="card"><input type="radio" name="trim" value="rwd" class="zero" checked><span>Propulsion</span> <span>306 €</span></label><label class="card"><input type="radio" name="trim" value="lr" class="zero"><span>Grande Autonomie</span> <span>462 €</span></label><label class="card"><input type="radio" name="trim" value="perf" class="nopointer"><span>Performance</span> <span>829 €</span></label></fieldset><p id="terms-text">Terms text</p><p id="status">choices ready</p><script>document.addEventListener('change',()=>{document.getElementById('status').textContent='state: '+[...document.querySelectorAll('input:checked')].map((input)=>input.type==='radio'?input.name+'='+input.value:input.name).join(' ');});</script></body></html>"###;
const CONFIGURATOR: &str = r###"<html><head><meta charset="utf-8"><title>Configurator</title><style>.card{display:flex;flex-direction:column;border:1px solid #999;padding:8px;margin:4px;width:320px}.swatch{display:block;width:40px;height:40px;background:#fc0}li::before{content:"• "}</style></head><body><h2>Finition (2)</h2><div role="radiogroup" aria-label="Finition"><div role="radio" aria-checked="true" tabindex="0" class="card" data-code="style" aria-labelledby="trim-label-style trim-attributes-style"><div><div id="trim-label-style"><p>Style</p></div></div><div><ul id="trim-attributes-style"><li><p>Phares Full LED</p></li><li><p>BLIS</p></li></ul></div><div><a href="#style-specs" aria-label="Voir plus">Voir plus</a></div></div><div role="radio" aria-checked="false" tabindex="-1" class="card" data-code="select" aria-labelledby="trim-label-select trim-attributes-select"><div><div id="trim-label-select"><p>Select</p></div></div><div><ul id="trim-attributes-select"><li><p>Jantes alliage 19''</p></li></ul></div><div><a href="#select-specs" aria-label="Voir plus">Voir plus</a></div></div></div><h2>Couleur (2)</h2><div role="radiogroup" aria-label="Couleur"><div role="radio" aria-checked="true" tabindex="0" style="cursor:pointer" data-code="yellow"><img alt="Jaune Vivid" width="40" height="40" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='40'%3E%3Crect width='40' height='40' fill='%23fc0'/%3E%3C/svg%3E"></div><div role="radio" aria-checked="false" tabindex="-1" style="cursor:pointer" data-code="white"><img alt="Blanc Glacier" width="40" height="40" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='40'%3E%3Crect width='40' height='40' fill='%23fc0'/%3E%3C/svg%3E"></div></div><h3>Jante sans nom</h3><div role="radiogroup"><div role="radio" aria-checked="false" tabindex="-1" class="card" data-code="rim"><a href="#rim-specs" class="swatch"></a></div></div><h3>Add a profile</h3><div><button type="button"><img alt="LinkedIn" width="16" height="16" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='40'%3E%3Crect width='40' height='40' fill='%23fc0'/%3E%3C/svg%3E">LinkedIn</button><button type="button"><img alt="Instagram" width="16" height="16" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='40'%3E%3Crect width='40' height='40' fill='%23fc0'/%3E%3C/svg%3E">Instagram</button></div><p id="status">configurator ready</p><script>document.querySelectorAll('[role=radio]').forEach((radio)=>radio.addEventListener('click',(event)=>{if(event.target.closest('a'))return;radio.parentElement.querySelectorAll('[role=radio]').forEach((other)=>other.setAttribute('aria-checked',String(other===radio)));document.getElementById('status').textContent='chose '+radio.dataset.code;}));</script></body></html>"###;
const LINKED_TERMS: &str = r###"<html><head><meta charset="utf-8"><title>Terms</title><style>.zero{position:absolute;opacity:0;width:0;height:0;margin:0}.box{display:inline-block;width:16px;height:16px;border:1px solid #333}label{display:inline-block;padding:4px}</style></head><body><input type="checkbox" id="terms" class="zero" name="terms"><label for="terms"><span class="box"></span> I accept the <a href="#terms-text">terms and conditions of carriage</a></label><p id="terms-text">Terms text</p><p id="status">followed 0 times</p><script>let followed=0;document.querySelector('a').addEventListener('click',()=>{followed+=1;document.getElementById('status').textContent='followed '+followed+' times';});</script></body></html>"###;
const BOOKING: &str = r###"<html><head><meta charset="utf-8"><title>Booking</title></head><body><select id="room" aria-label="Room"><option value="" disabled selected>Choose a room</option><optgroup label="Harbor"><option value="harbor-single">Single</option><option value="harbor-double">Double</option></optgroup><option value="closed" disabled>Closed</option><optgroup label="Annex" disabled><option value="annex-double">Double</option></optgroup><optgroup label="Garden"><option value="garden-single">Single</option><option value="garden-double">Double</option></optgroup><option value="hidden-double" hidden>Double</option></select><select id="floor" aria-label="Floor"><option value="floor-1">Floor 1</option><option value="floor-2">Floor 2</option><option value="floor-3">Floor 3</option><option value="floor-4">Floor 4</option><option value="floor-5">Floor 5</option><option value="floor-6">Floor 6</option><option value="floor-7">Floor 7</option><option value="floor-8">Floor 8</option><option value="floor-9">Floor 9</option><option value="floor-10">Floor 10</option><option value="floor-11">Floor 11</option><option value="floor-12">Floor 12</option><option value="floor-13">Floor 13</option><option value="floor-14">Floor 14</option><option value="floor-15">Floor 15</option><option value="floor-16">Floor 16</option><option value="floor-17">Floor 17</option><option value="floor-18">Floor 18</option><option value="floor-19">Floor 19</option><option value="floor-20">Floor 20</option><option value="floor-21">Floor 21</option><option value="floor-22">Floor 22</option><option value="floor-23">Floor 23</option><option value="floor-24">Floor 24</option><option value="floor-25">Floor 25</option><option value="floor-26">Floor 26</option><option value="floor-27">Floor 27</option><option value="floor-28">Floor 28</option><option value="floor-29">Floor 29</option><option value="floor-30">Floor 30</option><option value="floor-31">Floor 31</option><option value="floor-32">Floor 32</option><option value="floor-33">Floor 33</option><option value="floor-34">Floor 34</option><option value="floor-35">Floor 35</option><option value="floor-36">Floor 36</option><option value="floor-37">Floor 37</option><option value="floor-38">Floor 38</option><option value="floor-39">Floor 39</option><option value="floor-40">Floor 40</option><option value="floor-41">Floor 41</option><option value="floor-42">Floor 42</option><option value="floor-43">Floor 43</option><option value="floor-44">Floor 44</option><option value="floor-45">Floor 45</option><option value="floor-46">Floor 46</option><option value="floor-47">Floor 47</option><option value="floor-48">Floor 48</option><option value="floor-49">Floor 49</option><option value="floor-50">Floor 50</option><option value="floor-51">Floor 51</option><option value="floor-52">Floor 52</option><option value="floor-53">Floor 53</option><option value="floor-54">Floor 54</option><option value="floor-55">Floor 55</option><option value="floor-56">Floor 56</option><option value="floor-57">Floor 57</option><option value="floor-58">Floor 58</option><option value="floor-59">Floor 59</option><option value="floor-60">Floor 60</option><option value="floor-61">Floor 61</option><option value="floor-62">Floor 62</option><option value="floor-63">Floor 63</option><option value="floor-64">Floor 64</option><option value="floor-65">Floor 65</option><option value="floor-66">Floor 66</option><option value="floor-67">Floor 67</option><option value="floor-68">Floor 68</option><option value="floor-69">Floor 69</option><option value="floor-70">Floor 70</option><option value="floor-71">Floor 71</option><option value="floor-72">Floor 72</option><option value="floor-73">Floor 73</option><option value="floor-74">Floor 74</option><option value="floor-75">Floor 75</option><option value="floor-76">Floor 76</option><option value="floor-77">Floor 77</option><option value="floor-78">Floor 78</option><option value="floor-79">Floor 79</option><option value="floor-80">Floor 80</option><option value="floor-81">Floor 81</option><option value="floor-82">Floor 82</option><option value="floor-83">Floor 83</option><option value="floor-84">Floor 84</option><option value="floor-85">Floor 85</option><option value="floor-86">Floor 86</option><option value="floor-87">Floor 87</option><option value="floor-88">Floor 88</option><option value="floor-89">Floor 89</option><option value="floor-90">Floor 90</option><option value="floor-91">Floor 91</option><option value="floor-92">Floor 92</option><option value="floor-93">Floor 93</option><option value="floor-94">Floor 94</option><option value="floor-95">Floor 95</option><option value="floor-96">Floor 96</option><option value="floor-97">Floor 97</option><option value="floor-98">Floor 98</option><option value="floor-99">Floor 99</option><option value="floor-100">Floor 100</option><option value="floor-101">Floor 101</option><option value="floor-102">Floor 102</option><option value="floor-103">Floor 103</option><option value="floor-104">Floor 104</option><option value="floor-105">Floor 105</option><option value="floor-106">Floor 106</option><option value="floor-107">Floor 107</option><option value="floor-108">Floor 108</option><option value="floor-109">Floor 109</option><option value="floor-110">Floor 110</option><option value="floor-111">Floor 111</option><option value="floor-112">Floor 112</option><option value="floor-113">Floor 113</option><option value="floor-114">Floor 114</option><option value="floor-115">Floor 115</option><option value="floor-116">Floor 116</option><option value="floor-117">Floor 117</option><option value="floor-118">Floor 118</option><option value="floor-119">Floor 119</option><option value="floor-120">Floor 120</option><option value="floor-121" disabled>Floor 121</option></select><p id="status">booking ready</p><script>const seen={room:'',floor:''};for(const select of document.querySelectorAll('select'))for(const type of ['input','change'])select.addEventListener(type,(event)=>{seen[select.id]+=type[0]+(event.isTrusted?'':'!');document.getElementById('status').textContent='room events: '+seen.room+'. floor events: '+seen.floor+'.';});</script></body></html>"###;

fn refs_of(content: &str) -> CaseOutcome<BTreeMap<&'static str, String>> {
    let mut refs = BTreeMap::new();
    for (key, needle) in NAMES {
        refs.insert(key, snapshot_ref(content, needle)?);
    }
    Ok(refs)
}

fn at(refs: &BTreeMap<&'static str, String>, key: &str) -> CaseOutcome<String> {
    refs.get(key)
        .map(|reference| format!("@{reference}"))
        .ok_or_else(|| CaseError::error("KeyError", key))
}

fn first_ref(matches: &[Value]) -> String {
    matches
        .first()
        .map(|found| text(&found["ref"]))
        .unwrap_or_default()
}

fn visually_hidden_native_choices_get_exact_targets(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let url = write_fixture(ctx, "choices.html", STYLED_CHOICES)?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        ctx.session_result(&session, &["wait", "--text", "choices ready"])?;
        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);

        ctx.assert_not_contains("no-ref", &snapshot)?;
        let refs = refs_of(&snapshot)?;
        for (key, reference) in &refs {
            ctx.subtest(&format!("control={key}"), |ctx| {
                let name = key.split('-').next().unwrap_or(key);
                ctx.assert_eq(
                    json!({"value": name}),
                    ctx.session_result(
                        &session,
                        &["get", "attribute", &format!("@{reference}"), "name"],
                    )?,
                )
            });
        }

        let found = ctx.session_result(
            &session,
            &["find", "role", "checkbox", "--name", "hot meal"],
        )?;
        let meal = items(&found["matches"]);
        ctx.assert_eq(1, meal.len())?;
        ctx.assert_eq(
            "Hot meal",
            meal.first().map_or(Value::Null, |row| row["name"].clone()),
        )?;
        ctx.assert_eq(
            json!({"value": "meal"}),
            ctx.session_result(&session, &["get", "attribute", &first_ref(meal), "name"])?,
        )?;
        let found = ctx.session_result(
            &session,
            &["find", "role", "radio", "--name", "Performance 829 €"],
        )?;
        ctx.assert_eq(
            json!(["Performance 829 €"]),
            field(&found["matches"], "name"),
        )?;
        let performance = first_ref(items(&found["matches"]));
        ctx.assert_eq(
            json!({"value": "perf"}),
            ctx.session_result(&session, &["get", "attribute", &performance, "value"])?,
        )?;

        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
        let refs = refs_of(&snapshot)?;
        for key in ["legroom", "meal", "bag", "lounge", "terms"] {
            ctx.session_result(&session, &["check", &at(&refs, key)?])?;
        }
        ctx.session_result(
            &session,
            &["wait", "--text", "state: legroom meal bag lounge terms"],
        )?;
        ctx.session_result(&session, &["uncheck", &at(&refs, "meal")?])?;
        ctx.session_result(&session, &["check", &at(&refs, "legroom")?])?;
        ctx.session_result(
            &session,
            &["wait", "--text", "state: legroom bag lounge terms"],
        )?;
        ctx.assert_eq(
            json!({"url": url}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;

        ctx.session_result(&session, &["click", &at(&refs, "trim-perf")?])?;
        ctx.session_result(&session, &["wait", "--text", "trim=perf"])?;
        ctx.session_result(&session, &["check", &at(&refs, "trim-lr")?])?;
        ctx.session_result(&session, &["wait", "--text", "trim=lr"])?;
        let refused = ctx.session_error(&session, &["uncheck", &at(&refs, "trim-lr")?])?;
        ctx.assert_eq("invalid_target", &refused["code"])?;
        ctx.stop_broker()
    })
}

fn shown_option(value: Option<&str>) -> String {
    value.map_or_else(|| "None".to_owned(), |value| format!("'{value}'"))
}

fn select_reaches_the_named_option_whatever_label_it_shares(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let url = write_fixture(ctx, "booking.html", BOOKING)?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let mut room = String::new();
        let mut current: Option<&str> = None;
        let mut changes = 0_usize;
        let starts: Vec<(Option<&str>, &str)> = DOUBLES
            .iter()
            .map(|goal| (None, *goal))
            .chain(
                ROOMS
                    .iter()
                    .flat_map(|start| DOUBLES.iter().map(move |goal| (Some(*start), *goal))),
            )
            .collect();
        for (start, goal) in starts {
            if start.is_none() {
                ctx.session_result(&session, &["tab", "new", &url])?;
                ctx.session_result(&session, &["wait", "--text", "booking ready"])?;
                let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
                room = format!("@{}", snapshot_ref(&snapshot, r#"combobox "Room""#)?);
                current = None;
                changes = 0;
            }
            for value in [start, Some(goal)] {
                let Some(value) = value else {
                    continue;
                };
                if Some(value) == current {
                    continue;
                }
                let name = format!(
                    "start={}, goal='{goal}', value='{value}'",
                    shown_option(start)
                );
                ctx.subtest(&name, |ctx| {
                    ctx.session_result(&session, &["select", &room, value])?;
                    ctx.assert_eq(
                        json!({"value": value}),
                        ctx.session_result(&session, &["get", "value", &room])?,
                    )
                });
                current = Some(value);
                changes += 1;
                ctx.session_result(
                    &session,
                    &[
                        "wait",
                        "--text",
                        &format!("room events: {}.", "ic".repeat(changes)),
                    ],
                )?;
            }
        }

        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
        let floor = format!("@{}", snapshot_ref(&snapshot, r#"combobox "Floor""#)?);
        for value in [60, FLOORS, 3, FLOORS - 2] {
            let option = format!("floor-{value}");
            ctx.session_result(&session, &["select", &floor, &option])?;
            ctx.assert_eq(
                json!({"value": option}),
                ctx.session_result(&session, &["get", "value", &floor])?,
            )?;
        }
        ctx.session_result(
            &session,
            &[
                "wait",
                "--text",
                &format!("floor events: {}.", "ic".repeat(4)),
            ],
        )?;
        ctx.stop_broker()
    })
}

fn followed_count(snapshot: &str) -> Option<String> {
    let mut rest = snapshot;
    while let Some(at) = rest.find("followed ") {
        let after = rest.get(at + "followed ".len()..).unwrap_or_default();
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty()
            && after
                .get(digits.len()..)
                .is_some_and(|tail| tail.starts_with(" times"))
        {
            return Some(digits);
        }
        rest = rest.get(at + 1..).unwrap_or_default();
    }
    None
}

fn label_presses_never_follow_a_link_inside_the_label(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let url = write_fixture(ctx, "terms.html", LINKED_TERMS)?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        ctx.session_result(&session, &["wait", "--text", "followed 0 times"])?;
        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
        let terms = snapshot_ref(
            &snapshot,
            r#"checkbox "I accept the terms and conditions of carriage""#,
        )?;
        let mut outcomes: BTreeMap<String, usize> = BTreeMap::new();
        for press in 0..LABEL_PRESSES {
            let command = if press % 2 == 1 { "uncheck" } else { "check" };
            let completed = ctx.cli(Some(&session), &[command, &format!("@{terms}"), "--json"])?;
            let payload: Value = serde_json::from_str(&completed.stdout)
                .map_err(|error| CaseError::error("JSONDecodeError", error))?;
            let outcome = if payload["status"] == "succeeded" {
                "succeeded".to_owned()
            } else {
                text(&payload["error"]["code"])
            };
            *outcomes.entry(outcome).or_default() += 1;
        }
        let read = content(&ctx.session_result(&session, &["snapshot"])?);
        let Some(followed) = followed_count(&read) else {
            return ctx.fail("followed is None");
        };
        ctx.assert_eq_msg("0", followed, &json!(outcomes).to_string())?;
        ctx.assert_eq(
            json!({"url": url}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;
        ctx.assert_eq(json!({"succeeded": LABEL_PRESSES}), &outcomes)?;
        ctx.stop_broker()
    })
}

fn unnamed_radios(content: &str) -> Vec<String> {
    content
        .split('\n')
        .filter_map(|line| {
            let reference = line
                .trim_start()
                .strip_prefix("- radio [ref=")?
                .strip_suffix(']')?;
            let digits = reference.strip_prefix('e')?;
            (!digits.is_empty() && digits.chars().all(|digit| digit.is_ascii_digit()))
                .then(|| reference.to_owned())
        })
        .collect()
}

fn radios_named_by_their_content_keep_the_browser_name(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let url = write_fixture(ctx, "configurator.html", CONFIGURATOR)?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        ctx.session_result(&session, &["wait", "--text", "configurator ready"])?;
        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);

        let style = snapshot_ref(&snapshot, r#"radio "Style • Phares Full LED • BLIS""#)?;
        let select = snapshot_ref(&snapshot, r#"radio "Select • Jantes alliage 19''""#)?;
        let yellow = snapshot_ref(&snapshot, r#"radio "Jaune Vivid""#)?;
        snapshot_ref(&snapshot, r#"radio "Blanc Glacier""#)?;
        snapshot_ref(&snapshot, r#"button "LinkedInLinkedIn""#)?;
        snapshot_ref(&snapshot, r#"button "InstagramInstagram""#)?;
        for (reference, code) in [(&style, "style"), (&select, "select"), (&yellow, "yellow")] {
            ctx.assert_eq(
                json!({"value": code}),
                ctx.session_result(
                    &session,
                    &["get", "attribute", &format!("@{reference}"), "data-code"],
                )?,
            )?;
        }
        let unnamed = unnamed_radios(&snapshot);
        ctx.assert_eq_msg(1, unnamed.len(), &snapshot)?;
        let rim = unnamed.first().cloned().unwrap_or_default();
        ctx.assert_eq(
            json!({"value": "rim"}),
            ctx.session_result(
                &session,
                &["get", "attribute", &format!("@{rim}"), "data-code"],
            )?,
        )?;
        ctx.assert_not_contains(r#"radio "Jante sans nom""#, &snapshot)?;

        let found = ctx.session_result(
            &session,
            &[
                "find",
                "role",
                "radio",
                "--name",
                "Select • Jantes alliage 19''",
            ],
        )?;
        let found = items(&found["matches"]);
        ctx.assert_eq(1, found.len())?;
        ctx.assert_eq(
            json!({"value": "select"}),
            ctx.session_result(
                &session,
                &["get", "attribute", &first_ref(found), "data-code"],
            )?,
        )?;
        let radios = ctx.session_result(&session, &["find", "role", "radio"])?;
        ctx.assert_eq(
            json!([
                "Style • Phares Full LED • BLIS",
                "Select • Jantes alliage 19''",
                "Jaune Vivid",
                "Blanc Glacier",
                null,
            ]),
            field(&radios["matches"], "name"),
        )?;
        let buttons = ctx.session_result(
            &session,
            &["find", "role", "button", "--name", "linkedinlinkedin"],
        )?;
        ctx.assert_eq(
            json!(["LinkedInLinkedIn"]),
            field(&buttons["matches"], "name"),
        )?;
        ctx.assert_true(
            items(&buttons["matches"])
                .first()
                .is_some_and(|button| !button["ref"].is_null()),
            "unexpectedly None",
        )?;
        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
        let select = snapshot_ref(&snapshot, r#"radio "Select • Jantes alliage 19''""#)?;
        let white = snapshot_ref(&snapshot, r#"radio "Blanc Glacier""#)?;
        ctx.session_result(&session, &["click", &format!("@{select}")])?;
        ctx.session_result(&session, &["wait", "--text", "chose select"])?;
        ctx.session_result(&session, &["click", &format!("@{white}")])?;
        ctx.session_result(&session, &["wait", "--text", "chose white"])?;
        ctx.stop_broker()
    })
}

#[cfg(test)]
mod tests {
    use super::{followed_count, unnamed_radios};

    #[test]
    fn the_followed_count_is_read_from_the_status_line() {
        assert_eq!(
            Some("12".to_owned()),
            followed_count("x followed 12 times\ny")
        );
        assert_eq!(None, followed_count("followed often"));
    }

    #[test]
    fn unnamed_radios_are_lines_of_a_bare_radio_ref() {
        let content = "- radio \"Named\" [ref=e1]\n  - radio [ref=e2]\n- radio [ref=x3]";
        assert_eq!(vec!["e2".to_owned()], unnamed_radios(content));
    }
}
