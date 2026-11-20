use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use betake_artifacts::{
    ArtifactStore, Captures, Downloads, InvalidArtifact, Layout, Looks, StoreError, Wall,
};
use serde_json::{Value, json};

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error(
        "usage: artifact_store captures|looks|downloads DIRECTORY, with a JSON list of steps on stdin that starts with an open"
    )]
    Usage,
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Invalid(#[from] InvalidArtifact),
}

fn at(step: &Value) -> Result<Wall, Failure> {
    step["at"]
        .as_i64()
        .map(Wall::from_micros)
        .ok_or(Failure::Usage)
}

fn text<'step>(step: &'step Value, field: &str) -> Result<&'step str, Failure> {
    step[field].as_str().ok_or(Failure::Usage)
}

fn perform<L: Layout>(store: &mut ArtifactStore<L>, step: &Value) -> Result<Value, Failure> {
    match text(step, "op")? {
        "list" => Ok(store
            .artifacts(at(step)?)?
            .into_iter()
            .map(|artifact| json!([artifact.id.to_string(), L::name_part(&artifact.name)]))
            .collect()),
        "next-expiry" => {
            Ok(json!(store.until_next_expiry(at(step)?)?.map(|delay| {
                u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX)
            })))
        }
        "expire" => Ok(json!(store.expire(at(step)?)?)),
        "purge" => Ok(json!(store.purge()?)),
        "write" => {
            let name = L::name_from_part(step["name"].as_str()).ok_or(InvalidArtifact::Name)?;
            let id = text(step, "id")?.parse()?;
            let content = text(step, "content")?.as_bytes();
            let id = store.write(content, [id], name.clone(), at(step)?)?;
            Ok(json!(store.path_of(&id, &name)))
        }
        _ => Err(Failure::Usage),
    }
}

fn failed(failure: &Failure) -> Value {
    json!({ "error": failure.to_string() })
}

fn run<L: Layout>(directory: PathBuf, steps: &[Value]) -> Vec<Value> {
    let Some((open, rest)) = steps.split_first() else {
        return vec![failed(&Failure::Usage)];
    };
    let opened = match text(open, "op") {
        Ok("open") => at(open).and_then(|now| Ok(ArtifactStore::<L>::open(directory, now)?)),
        Ok(_) | Err(_) => Err(Failure::Usage),
    };
    let mut store = match opened {
        Ok(store) => store,
        Err(failure) => return vec![failed(&failure)],
    };
    let mut results = vec![Value::Null];
    for step in rest {
        match perform(&mut store, step) {
            Ok(result) => results.push(result),
            Err(failure) => {
                results.push(failed(&failure));
                break;
            }
        }
    }
    results
}

fn steps() -> Option<Vec<Value>> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).ok()?;
    serde_json::from_str(&input).ok()
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (Some(steps), [kind, directory]) = (steps(), arguments.as_slice()) else {
        let _ = writeln!(std::io::stderr(), "{}", Failure::Usage);
        return ExitCode::FAILURE;
    };
    let directory = PathBuf::from(directory);
    let results = match kind.as_str() {
        "captures" => run::<Captures>(directory, &steps),
        "looks" => run::<Looks>(directory, &steps),
        "downloads" => run::<Downloads>(directory, &steps),
        _ => vec![failed(&Failure::Usage)],
    };
    match writeln!(std::io::stdout(), "{}", Value::Array(results)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
