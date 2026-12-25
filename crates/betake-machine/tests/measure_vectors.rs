use std::cell::RefCell;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use betake_machine::{
    COMMAND_LIMIT, Connector, Host, LinkFailure, MachineMeasureError, MeasuredDisplay,
    MeasuredMachine, Platform, RunFailure, TextEncoding, measure_machine, reset_time_zone_path,
};
use serde_json::{Value, json};

type Checked<T> = Result<T, Box<dyn Error>>;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/machine-measure")
}

fn text<'a>(value: &'a Value, key: &str) -> Checked<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("no text {key} in {value}").into())
}

struct RecordedHost<'a> {
    vectors: &'a Value,
    case: &'a Value,
    runs: RefCell<Vec<Value>>,
}

impl RecordedHost<'_> {
    fn program(&self, executable: &str, arguments: &[&str]) -> Option<&Value> {
        let programs = self.case["programs"].as_object()?;
        let program = programs
            .iter()
            .find(|(name, program)| program["path"].as_str().unwrap_or(name) == executable)
            .map(|(_, program)| program)?;
        let Some(scripts) = program.get("scripts") else {
            return Some(program);
        };
        let screen = self.vectors["screen_script_arguments"].as_array()?;
        let screen = screen.iter().skip(1).map(Value::as_str);
        if screen.eq(arguments.iter().copied().map(Some)) {
            Some(&scripts["screen"])
        } else {
            Some(&scripts["fonts"])
        }
    }

    fn printed(program: &Value) -> Option<Vec<u8>> {
        if let Some(recording) = program["recording"].as_str() {
            return fs::read(fixtures().join("recordings").join(recording)).ok();
        }
        if let Some(hex) = program["stdout_hex"].as_str() {
            return hex
                .as_bytes()
                .chunks(2)
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
                .collect();
        }
        program["stdout"]
            .as_str()
            .map(|printed| printed.as_bytes().to_vec())
    }
}

impl Host for RecordedHost<'_> {
    fn find(&self, program: &str) -> Option<PathBuf> {
        self.case["programs"][program]["path"]
            .as_str()
            .map(PathBuf::from)
    }

    fn run(
        &self,
        executable: &Path,
        arguments: &[&str],
        limit: Duration,
    ) -> Result<Vec<u8>, RunFailure> {
        assert_eq!(
            Some(limit.as_secs_f64()),
            self.vectors["limit_seconds"].as_f64()
        );
        let executable = executable.to_string_lossy();
        let mut run = vec![json!(executable)];
        run.extend(arguments.iter().map(|argument| json!(argument)));
        self.runs.borrow_mut().push(Value::Array(run));
        let program = self
            .program(&executable, arguments)
            .ok_or(RunFailure::Unstartable)?;
        if program["failure"] == "timeout" {
            return Err(RunFailure::TimedOut);
        }
        Self::printed(program).ok_or(RunFailure::Unstartable)
    }

    fn text_encoding(&self) -> TextEncoding {
        match self.case["encoding"].as_str() {
            Some("latin-1") => TextEncoding::Latin1,
            Some("iso8859-15") => TextEncoding::Latin9,
            Some("ascii") => TextEncoding::Ascii,
            Some(_) | None => TextEncoding::Utf8,
        }
    }

    fn variable(&self, name: &str) -> Option<String> {
        self.case["environment"][name].as_str().map(str::to_owned)
    }

    fn local_time_link(&self, local_time: &Path) -> Result<String, LinkFailure> {
        assert_eq!(
            Some(local_time.to_string_lossy().as_ref()),
            self.vectors["local_time"].as_str()
        );
        let local_time = &self.case["local_time"];
        match (local_time["link"].as_str(), local_time["failure"].as_str()) {
            (Some(link), _) => Ok(link.to_owned()),
            (None, Some("missing")) => Err(LinkFailure::Missing),
            (None, _) => Err(LinkFailure::Unreadable),
        }
    }

    fn connectors(&self, directory: &Path) -> Vec<Connector> {
        assert_eq!(directory, Path::new("/sys/class/drm"));
        self.case["connectors"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|connector| Connector {
                name: connector["name"].as_str().unwrap_or_default().to_owned(),
                status: connector["status"].as_str().map(str::to_owned),
            })
            .collect()
    }

    fn logical_cores(&self) -> u32 {
        self.case["cores"]
            .as_u64()
            .and_then(|cores| u32::try_from(cores).ok())
            .unwrap_or_default()
    }
}

fn display(display: MeasuredDisplay) -> Value {
    json!({
        "screen": {"width": display.screen.width(), "height": display.screen.height()},
        "available": {
            "left": display.available.left(),
            "top": display.available.top(),
            "width": display.available.width(),
            "height": display.available.height(),
        },
        "pixel_ratio": display.pixel_ratio,
        "colour_depth": display.colour_depth.number(),
        "hdr": display.hdr,
        "refresh_rate": display.refresh_rate,
    })
}

fn outcome(measured: Result<MeasuredMachine, MachineMeasureError>) -> Checked<Value> {
    let machine = match measured {
        Ok(machine) => machine,
        Err(error) => {
            let kind = match error {
                MachineMeasureError::Identity(_) => "identity",
                MachineMeasureError::NotInstalled(_)
                | MachineMeasureError::DidNotAnswer(_)
                | MachineMeasureError::MainDisplayUndescribed
                | MachineMeasureError::MainDisplayIncomplete
                | MachineMeasureError::FontsUnlisted
                | MachineMeasureError::NoRefreshRate
                | MachineMeasureError::DisplayNeedsX
                | MachineMeasureError::NoLanguage
                | MachineMeasureError::TimeZoneUnreadable
                | MachineMeasureError::NoTimeZone => "measure",
            };
            return Ok(json!({"error": error.to_string(), "kind": kind}));
        }
    };
    let identity = match machine.identity(None) {
        Ok(identity) => json!({"record": serde_json::from_slice::<Value>(&identity.encoded())?}),
        Err(error) => json!({"error": error.to_string()}),
    };
    Ok(json!({
        "measurement": {
            "display": machine.display.map(display),
            "fonts": machine.fonts,
            "logical_cores": machine.logical_cores,
            "time_zone": machine.time_zone,
            "languages": machine.languages,
        },
        "identity": identity,
    }))
}

fn expected(case: &Value) -> Checked<(Value, &[Value])> {
    let runs = case["runs"].as_array().ok_or("no runs")?;
    Ok((case.get("rust").unwrap_or(&case["python"]).clone(), runs))
}

#[test]
fn recorded_tool_output_gives_the_measurement_python_gives() -> Checked<()> {
    reset_time_zone_path(Some(vec![
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/machine/zoneinfo"),
    ]));
    let vectors: Value = serde_json::from_str(&fs::read_to_string(fixtures().join("cases.json"))?)?;
    let cases = vectors["cases"].as_array().ok_or("no cases")?;
    assert_eq!(
        Some(COMMAND_LIMIT.as_secs_f64()),
        vectors["limit_seconds"].as_f64()
    );
    let mut built_in = 0;
    for case in cases {
        let name = text(case, "name")?;
        let platform = match text(case, "platform")? {
            "darwin" => Platform::MacOs,
            _ => Platform::Linux,
        };
        let host = RecordedHost {
            vectors: &vectors,
            case,
            runs: RefCell::new(Vec::new()),
        };
        let measured = measure_machine(platform, &host);
        if let Ok(machine) = &measured
            && machine.display.is_none()
        {
            assert_eq!(
                display(machine.presented_display()),
                vectors["built_in_display"],
                "{name}"
            );
            built_in += 1;
        }
        let (outcome_expected, runs) = expected(case)?;
        assert_eq!(outcome(measured)?, outcome_expected, "{name}");
        assert_eq!(host.runs.borrow().as_slice(), runs, "{name}");
    }
    assert!(built_in > 0);
    Ok(())
}

struct DesktopHost<'a> {
    environment: &'a [(&'a str, &'a str)],
    monitor: bool,
    xrandr: &'a [u8],
}

impl Host for DesktopHost<'_> {
    fn find(&self, program: &str) -> Option<PathBuf> {
        (program != "xprop").then(|| PathBuf::from(program))
    }

    fn run(&self, executable: &Path, _: &[&str], _: Duration) -> Result<Vec<u8>, RunFailure> {
        Ok(if executable == Path::new("fc-list") {
            b"Noto Sans\n".to_vec()
        } else if executable == Path::new("xrandr") {
            self.xrandr.to_vec()
        } else {
            Vec::new()
        })
    }

    fn text_encoding(&self) -> TextEncoding {
        TextEncoding::Utf8
    }

    fn variable(&self, name: &str) -> Option<String> {
        self.environment
            .iter()
            .find(|(set, _)| *set == name)
            .map(|(_, value)| (*value).to_owned())
    }

    fn local_time_link(&self, _: &Path) -> Result<String, LinkFailure> {
        Err(LinkFailure::Missing)
    }

    fn connectors(&self, _: &Path) -> Vec<Connector> {
        if !self.monitor {
            return Vec::new();
        }
        vec![Connector {
            name: "card0-HDMI-A-1".to_owned(),
            status: Some("connected\n".to_owned()),
        }]
    }

    fn logical_cores(&self) -> u32 {
        4
    }
}

#[test]
fn only_a_desktop_the_broker_is_told_of_needs_an_x_display() {
    const X: (&str, &str) = ("DISPLAY", ":0");
    const NO_X: (&str, &str) = ("DISPLAY", "");
    const WAYLAND: (&str, &str) = ("WAYLAND_DISPLAY", "wayland-0");
    const NO_WAYLAND: (&str, &str) = ("WAYLAND_DISPLAY", "");
    const LANGUAGE: (&str, &str) = ("LANG", "en_US.UTF-8");
    const NO_OUTPUTS: &[u8] = b"Screen 0: minimum 8 x 8\n";
    let built_in = Ok(None);
    let needs_x = Err(MachineMeasureError::DisplayNeedsX);
    for (environment, monitor, xrandr, expected) in [
        (&[LANGUAGE][..], false, b"".as_slice(), &built_in),
        (&[LANGUAGE], true, b"", &built_in),
        (&[LANGUAGE, NO_X, NO_WAYLAND], true, b"", &built_in),
        (&[LANGUAGE, WAYLAND], false, b"", &needs_x),
        (&[LANGUAGE, WAYLAND], true, b"", &needs_x),
        (&[LANGUAGE, NO_X, WAYLAND], true, b"", &needs_x),
        (&[LANGUAGE, X], false, b"", &needs_x),
        (&[LANGUAGE, X], true, b"", &needs_x),
        (&[LANGUAGE, X], false, NO_OUTPUTS, &built_in),
        (&[LANGUAGE, X], true, NO_OUTPUTS, &needs_x),
        (&[LANGUAGE, X, WAYLAND], false, NO_OUTPUTS, &needs_x),
    ] {
        let host = DesktopHost {
            environment,
            monitor,
            xrandr,
        };
        let display = measure_machine(Platform::Linux, &host).map(|machine| machine.display);
        assert_eq!(&display, expected, "{environment:?}, monitor {monitor}");
    }
}
