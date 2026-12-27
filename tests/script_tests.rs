#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::path::{Path, PathBuf};

use libtest_mimic::{Arguments, Failed, Trial};
use script_integration_test_harness::{execute_integration_test, scenario::Scenario};
use test_utils::{Test, discover_all_tests};

trait TestExecutor {
    fn execute(self, manifest_dir: &Path) -> Result<(), Failed>;
    fn name(&self) -> String;
}

impl TestExecutor for Test {
    fn execute(self, manifest_dir: &Path) -> Result<(), Failed> {
        let script_asset_path = self.script_asset_path;
        let scenario_path = self.scenario_path.ok_or_else(|| {
            Failed::from(
                "Test does not have a scenario.bmsscenario file near to use for test".to_string(),
            )
        })?;
        println!(
            "Running test: {}, with scenario: {}",
            script_asset_path.display(),
            scenario_path.display()
        );

        let scenario = Scenario::from_scenario_file(&script_asset_path, &scenario_path)
            .map_err(|e| format!("{e:?}"))?; // print whole error from anyhow including source and backtrace

        Ok(execute_integration_test(manifest_dir, scenario)?)
    }

    fn name(&self) -> String {
        format!(
            "script_test - {} - {}",
            self.kind,
            self.script_asset_path
                .to_string_lossy()
                .split(&format!("tests{}data", std::path::MAIN_SEPARATOR))
                .last()
                .unwrap()
        )
    }
}

// run this with `cargo test --test script_tests`, or a part of the tests with `-- <part of the name>`
fn main() {
    // Parse command line arguments
    let mut args = Arguments::from_args();
    // looked up at runtime so the tests can run on a device, where the assets are somewhere else than where it was built
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    args.test_threads = Some(1); // force single-threaded to avoid issues with thread-local storage

    let tests = discover_all_tests(manifest_dir.clone(), |p| {
        p.script_asset_path.starts_with("tests")
    })
    .into_iter()
    .map(|t| {
        let manifest_dir = manifest_dir.clone();
        Trial::test(t.name(), move || t.execute(&manifest_dir))
    })
    .collect::<Vec<_>>();

    libtest_mimic::run(&args, tests).exit();
}
