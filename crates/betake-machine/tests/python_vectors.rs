use std::error::Error;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use betake_machine::{
    Area, ColourDepth, Graphics, MachineIdentity, MachineSetup, MachineSetupError, MeasuredDisplay,
    MeasuredMachine, PixelRatio, SetupReport, Size, identity_path, known_time_zone,
    load_machine_identity, reset_time_zone_path, source_repository,
};
use serde_json::{Value, json};

type Checked<T> = Result<T, Box<dyn Error>>;

fn vectors(name: &str) -> Checked<Value> {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/machine");
    reset_time_zone_path(Some(vec![fixtures.join("zoneinfo")]));
    Ok(serde_json::from_str(&fs::read_to_string(
        fixtures.join(name),
    )?)?)
}

fn text<'a>(value: &'a Value, key: &str) -> Checked<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("no text {key} in {value}").into())
}

fn number(value: &Value, key: &str) -> Checked<u64> {
    value[key]
        .as_u64()
        .ok_or_else(|| format!("no number {key} in {value}").into())
}

fn names(value: &Value, key: &str) -> Checked<Vec<String>> {
    let items = value[key].as_array().ok_or("no list")?;
    Ok(items
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect())
}

fn entries<'a>(value: &'a Value, key: &str) -> Checked<&'a Vec<Value>> {
    value[key]
        .as_array()
        .filter(|entries| !entries.is_empty())
        .ok_or_else(|| format!("no entries under {key}").into())
}

fn mode(value: &Value, key: &str) -> Checked<fs::Permissions> {
    Ok(fs::Permissions::from_mode(u32::from_str_radix(
        text(value, key)?,
        8,
    )?))
}

fn file_content(case: &Value) -> Checked<Vec<u8>> {
    match (&case["file"], &case["file_hex"]) {
        (Value::String(content), _) => Ok(content.as_bytes().to_vec()),
        (_, Value::String(hex)) => hex
            .as_bytes()
            .chunks(2)
            .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
            .collect(),
        (_, _) => Err("no file content".into()),
    }
}

fn scratch(name: &str) -> Checked<PathBuf> {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("betake-machine")
        .join(name);
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(&root)?;
    Ok(root)
}

fn encoded(identity: &MachineIdentity) -> Checked<String> {
    Ok(String::from_utf8(identity.encoded())?)
}

fn outcome(read: Result<MachineIdentity, impl ToString>) -> Checked<Value> {
    Ok(match read {
        Ok(identity) => json!({"encoded": encoded(&identity)?}),
        Err(refusal) => json!({"error": refusal.to_string()}),
    })
}

fn read_back(root: &Path, content: &[u8], file: u32, directory: u32) -> Checked<Value> {
    let path = identity_path(root);
    let profile = path.parent().ok_or("no profile directory")?;
    fs::create_dir_all(profile)?;
    fs::write(&path, content)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(file))?;
    fs::set_permissions(profile, fs::Permissions::from_mode(directory))?;
    outcome(load_machine_identity(&path))
}

fn edited(capture: &Value, edits: &[Value]) -> Checked<Value> {
    let mut record = capture.clone();
    for edit in edits {
        let path = names(edit, "path")?;
        let (last, parents) = path.split_last().ok_or("empty path")?;
        let mut container = &mut record;
        for key in parents {
            container = container.get_mut(key).ok_or("no such parent")?;
        }
        let container = container.as_object_mut().ok_or("not an object")?;
        if edit["remove"] == true {
            container.remove(last);
        } else {
            container.insert(last.clone(), edit["value"].clone());
        }
    }
    Ok(record)
}

fn measured(spec: &Value) -> Checked<MeasuredMachine> {
    let display = &spec["display"];
    let (screen, available) = (&display["screen"], &display["available"]);
    Ok(MeasuredMachine {
        display: if display.is_null() {
            None
        } else {
            Some(MeasuredDisplay {
                screen: Size::new(number(screen, "width")?, number(screen, "height")?)?,
                available: Area::new(
                    number(available, "left")?,
                    number(available, "top")?,
                    number(available, "width")?,
                    number(available, "height")?,
                )?,
                pixel_ratio: PixelRatio::new(number(display, "pixel_ratio")?)?,
                colour_depth: ColourDepth::new(number(display, "colour_depth")?)?,
                hdr: display["hdr"] == true,
                refresh_rate: u32::try_from(number(display, "refresh_rate")?)?,
            })
        },
        fonts: names(spec, "fonts")?,
        logical_cores: u32::try_from(number(spec, "logical_cores")?)?,
        time_zone: text(spec, "time_zone")?.to_owned(),
        languages: names(spec, "languages")?,
    })
}

fn reported(report: &SetupReport) -> Checked<Value> {
    let changes: Vec<Value> = report
        .changes()
        .into_iter()
        .map(|change| json!({"field": change.field.name(), "old": change.old, "new": change.new}))
        .collect();
    Ok(json!({
        "previous": report.previous().map(encoded).transpose()?,
        "identity": encoded(report.identity())?,
        "built_in_display": report.built_in_display(),
        "set_up": report.set_up(),
        "changes": changes,
        "notice": report.notice(),
        "text_applied": report.text(true),
        "text_pending": report.text(false),
    }))
}

struct Scenario {
    root: PathBuf,
    machine: Arc<Mutex<Option<MeasuredMachine>>>,
    setup: Option<MachineSetup>,
}

impl Scenario {
    fn launch(&mut self, repository: &Value) {
        let machine = Arc::clone(&self.machine);
        let repository = repository
            .as_str()
            .map_or_else(|| PathBuf::from("/nowhere"), |name| self.root.join(name));
        self.setup = Some(MachineSetup::new(
            self.root.join("data"),
            Some(repository),
            move || {
                let measured = machine.lock().ok().and_then(|machine| machine.clone());
                measured.ok_or_else(|| betake_machine::MachineMeasureError("unmeasured".into()))
            },
        ));
    }

    fn driven(&mut self, action: &Value) -> Checked<Result<Value, MachineSetupError>> {
        let setup = self.setup.as_mut().ok_or("no setup launched")?;
        Ok(match text(action, "do")? {
            "pending" => match setup.pending() {
                Ok(report) => Ok(json!({"report": reported(&report)?})),
                Err(refusal) => Err(refusal),
            },
            "apply" => match setup.apply() {
                Ok(report) => Ok(json!({"report": reported(&report)?})),
                Err(refusal) => Err(refusal),
            },
            "current" => match setup.current() {
                Ok(identity) => Ok(json!({"identity": encoded(&identity)?})),
                Err(refusal) => Err(refusal),
            },
            "take_reports" => {
                let reports = setup.take_reports();
                let reports: Checked<Vec<Value>> = reports.iter().map(reported).collect();
                Ok(json!({"reports": reports?}))
            }
            "observe_graphics" => {
                let graphics = &action["graphics"];
                let graphics = if graphics.is_null() {
                    None
                } else {
                    Some(Graphics::new(
                        text(graphics, "vendor")?,
                        text(graphics, "renderer")?,
                    )?)
                };
                setup.observe_graphics(graphics).map(|()| json!("done"))
            }
            unknown => return Err(format!("unknown step {unknown}").into()),
        })
    }

    fn result(&mut self, action: &Value) -> Checked<Value> {
        match text(action, "do")? {
            "measure" => {
                let machine = measured(&action["machine"])?;
                *self.machine.lock().map_err(|_| "poisoned")? = Some(machine);
            }
            "launch" => self.launch(&action["repository"]),
            "write" => {
                let path = self.root.join(text(action, "path")?);
                fs::create_dir_all(path.parent().ok_or("no parent")?)?;
                fs::write(path, text(action, "text")?)?;
            }
            "chmod" => {
                fs::set_permissions(self.root.join(text(action, "path")?), mode(action, "mode")?)?
            }
            _ => {
                return Ok(match self.driven(action)? {
                    Ok(result) => result,
                    Err(refusal) => {
                        let rooted = refusal
                            .to_string()
                            .replace(&*self.root.to_string_lossy(), "{root}");
                        json!({"error": rooted})
                    }
                });
            }
        }
        Ok(json!("done"))
    }

    fn stored(&self) -> (Value, Option<u64>) {
        let path = identity_path(&self.root.join("data"));
        match (fs::read_to_string(&path), fs::metadata(&path)) {
            (Ok(content), Ok(metadata)) => (Value::String(content), Some(metadata.ino())),
            (_, _) => (Value::Null, None),
        }
    }
}

#[test]
fn stored_identities_read_and_write_back_as_python_does() {
    let vectors = vectors("identity.json").unwrap();
    for case in entries(&vectors, "stored").unwrap() {
        let name = text(case, "name").unwrap();
        let root = scratch("stored").unwrap();
        let content = file_content(case).unwrap();
        assert_eq!(
            case["outcome"],
            read_back(&root, &content, 0o600, 0o700).unwrap(),
            "{name}"
        );
    }
    let written = file_content(&vectors["stored"][0]).unwrap();
    for case in entries(&vectors, "unsafe").unwrap() {
        let root = scratch("unsafe").unwrap();
        let file = mode(case, "file_mode").unwrap().mode();
        let directory = mode(case, "directory_mode").unwrap().mode();
        assert_eq!(
            case["outcome"],
            read_back(&root, &written, file, directory).unwrap(),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn captures_give_the_identity_or_refusal_python_gives() {
    let vectors = vectors("identity.json").unwrap();
    for case in entries(&vectors, "captures").unwrap() {
        let record = edited(
            &vectors["capture"],
            entries(case, "edits").map_or(&[], Vec::as_slice),
        )
        .unwrap();
        let read = MachineIdentity::from_capture(record.as_object().unwrap());
        assert_eq!(case["outcome"], outcome(read).unwrap(), "{}", case["name"]);
    }
}

#[test]
fn a_zone_is_known_where_python_finds_its_file() {
    let vectors = vectors("identity.json").unwrap();
    for zone in entries(&vectors, "zones").unwrap() {
        let name = text(zone, "name").unwrap();
        assert_eq!(zone["known"], known_time_zone(name), "{name}");
    }
}

#[test]
fn machine_setup_takes_every_step_as_python_does() {
    let vectors = vectors("setup.json").unwrap();
    for scenario in entries(&vectors, "scenarios").unwrap() {
        let name = text(scenario, "name").unwrap();
        let mut played = Scenario {
            root: scratch("setup").unwrap(),
            machine: Arc::new(Mutex::new(None)),
            setup: None,
        };
        for (index, step) in entries(scenario, "steps").unwrap().iter().enumerate() {
            let (_, before) = played.stored();
            let result = played.result(step).unwrap();
            let (stored, after) = played.stored();
            let at = format!("{name} step {index} {}", step["do"]);
            assert_eq!(step["result"], result, "{at}");
            assert_eq!(step["stored"], stored, "{at}");
            assert_eq!(step["replaced"], before != after, "{at}");
        }
    }
}

#[test]
fn the_repository_is_the_checkout_holding_the_program() {
    let root = std::env::temp_dir().join(format!("betake-machine-{}", std::process::id()));
    let repository = root.join("repository");
    let program = repository
        .join("target")
        .join("debug")
        .join("betake-broker");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::write(repository.join(".git"), "gitdir: elsewhere\n").unwrap();

    let expected = repository.canonicalize().unwrap();
    let found = source_repository(&program);
    let outside = source_repository(&root.join("installed").join("betake-broker"));
    fs::remove_dir_all(&root).unwrap();

    assert_eq!(Some(expected), found);
    assert_eq!(None, outside);
}
