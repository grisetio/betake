use std::io::Write as _;
use std::process::ExitCode;

use betake_live::clock;
use betake_live::engine::process_environ;
use betake_live::gate::{
    GateRun, USAGE, gate_engine, gate_environment, gate_suites, parse_arguments, quarantine_check,
};
use betake_live::registry::Platform;
use betake_live::report::{failing, gate_report_text, verdict, write_staged};
use betake_live::runner::run_engine_suite;
use betake_live::suites::ALL;

const USAGE_ERROR: u8 = 2;

fn exit(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn main() -> ExitCode {
    let options = match parse_arguments(std::env::args_os().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("betake-live: {error}\n{USAGE}");
            return ExitCode::from(USAGE_ERROR);
        }
    };
    let platform = Platform::current();
    let environ = process_environ();
    if options.list {
        let mut stdout = std::io::stdout().lock();
        for suite in gate_suites(ALL, &options.pattern, options.classes.as_deref()) {
            for test in suite.test_ids() {
                let _ = writeln!(stdout, "{test}");
            }
        }
        return ExitCode::SUCCESS;
    }
    if let Some(report) = &options.report {
        let suites = gate_suites(ALL, &options.pattern, options.classes.as_deref());
        return match run_engine_suite(&suites, report, &environ, platform) {
            Ok(code) => exit(code),
            Err(error) => {
                eprintln!("betake-live: {error}");
                ExitCode::from(USAGE_ERROR)
            }
        };
    }
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(error) => {
            eprintln!("betake-live: the gate cannot find its own binary: {error}");
            return ExitCode::from(USAGE_ERROR);
        }
    };
    let started = clock::now();
    let gate = GateRun {
        all: ALL,
        program,
        pattern: options.pattern.clone(),
        environ: gate_environment(&environ),
        platform,
        workers: options.workers,
        classes: options.classes.clone(),
    };
    let results: Vec<_> = options
        .engines
        .iter()
        .map(|engine| gate_engine(&gate, engine))
        .collect();
    for result in &results {
        for line in result.print_lines() {
            println!("{line}");
        }
    }
    let (declared, quarantines) =
        quarantine_check(ALL, &options.pattern, options.classes.as_deref());
    for line in quarantines.lines() {
        println!("{line}");
    }
    if let Some(path) = &options.json_report {
        let written = gate_report_text(
            &results,
            &quarantines,
            clock::seconds_since(started),
            Some(&declared),
            platform,
        )
        .and_then(|text| write_staged(path, &text));
        if let Err(error) = written {
            eprintln!("betake-live: {error}");
            return ExitCode::FAILURE;
        }
    }
    println!("{}", verdict(&results, &quarantines));
    if failing(&results, &quarantines).is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
