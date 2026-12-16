//! Stdio entry point and developer subcommands for the FFPR external AGP game module.

use std::env;
use std::io::{self, BufWriter, Write as _};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Context;
use ffpr_data::shared::Env;
use ffpr_module::chapter_run::run_chapter_run;
use ffpr_module::cli::{CliCommand, ParityDumpCommand, parse_cli_args};
use ffpr_module::convert_plan::run_convert_plan;
use ffpr_module::parity_chapter_facts::parity_dump_chapter_facts;
use ffpr_module::parity_chapter_sim::parity_dump_chapter_sim;
use ffpr_module::parity_data_gamedata::write_parity_data_gamedata;
use ffpr_module::parity_data_manifest::parity_dump_data_manifest;
use ffpr_module::parity_data_messages::parity_dump_data_messages;
use ffpr_module::parity_flag_graph::write_parity_flag_graph;
use ffpr_module::parity_plan_gate::parity_dump_plan_gate;
use ffpr_module::parity_plan_gate_data::parity_dump_plan_gate_data;
use ffpr_module::parity_script_summaries::write_parity_script_summaries;
use ffpr_module::parity_sim_replay::parity_dump_sim_replay;
use ffpr_module::parity_skill_run::parity_dump_skill_run;
use ffpr_module::{parity_dump_tools, run_on_large_stack, run_serve, wait_for_shutdown_signal};
use ffpr_runner::ChapterRunStatus;
use tokio_util::sync::CancellationToken;

mod chapter_report;

fn main() -> ExitCode {
    run_on_large_stack("ffpr-module", async_main)
}

async fn async_main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("convert-plan") {
        return match run_convert_plan(&args[1..], &Env::process()).await {
            Ok(output) => {
                let mut stdout = io::stdout().lock();
                if let Err(error) = stdout
                    .write_all(output.as_bytes())
                    .and_then(|()| stdout.flush())
                {
                    let _ = writeln!(io::stderr(), "写标准输出失败：{error}");
                    return ExitCode::FAILURE;
                }
                ExitCode::SUCCESS
            }
            Err(message) => {
                let _ = writeln!(io::stderr(), "{message}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("chapter-report") {
        return match chapter_report::run(&args[1..], &Env::process()).await {
            Ok(output) => {
                let mut stdout = io::stdout().lock();
                if let Err(error) = writeln!(stdout, "{output}").and_then(|()| stdout.flush()) {
                    let _ = writeln!(io::stderr(), "写标准输出失败：{error}");
                    return ExitCode::FAILURE;
                }
                ExitCode::SUCCESS
            }
            Err(message) => {
                let _ = writeln!(io::stderr(), "{message}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("chapter-run") {
        return run_chapter_run_subcommand(&args[1..]).await;
    }
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "[ffpr-module] {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Vec<String>) -> anyhow::Result<()> {
    let command = parse_cli_args(args).map_err(|message| anyhow::anyhow!(message))?;
    match command {
        CliCommand::Help(usage) => {
            let _ = writeln!(io::stderr(), "[ffpr-module] {usage}");
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::Tools { game, execute }) => {
            let output = parity_dump_tools(game, execute).await?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::DataManifest { game }) => {
            let output = parity_dump_data_manifest(game, &Env::process())?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::ScriptSummaries { game, part }) => {
            let mut stdout = BufWriter::new(io::stdout().lock());
            write_parity_script_summaries(game, part.as_deref(), &Env::process(), &mut stdout)?;
            stdout.flush().context("刷新标准输出失败")?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::DataMessages { game }) => {
            let output = parity_dump_data_messages(game, &Env::process())?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::DataGameData { game, part }) => {
            let mut stdout = BufWriter::new(io::stdout().lock());
            write_parity_data_gamedata(game, part.as_deref(), &Env::process(), &mut stdout)?;
            stdout.flush().context("刷新标准输出失败")?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::FlagGraph { game, part }) => {
            let mut stdout = BufWriter::new(io::stdout().lock());
            write_parity_flag_graph(game, part.as_deref(), &Env::process(), &mut stdout)?;
            stdout.flush().context("刷新标准输出失败")?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::PlanGate { game, plan_file }) => {
            let output = parity_dump_plan_gate(game, &plan_file, &Env::process()).await?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::PlanGateData { game, plan_file }) => {
            let output = parity_dump_plan_gate_data(game, &plan_file, &Env::process())?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::ChapterSim {
            game,
            plan_file,
            from,
        }) => {
            let output = parity_dump_chapter_sim(game, &plan_file, from, &Env::process()).await?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::SimReplay { recording }) => {
            let output = parity_dump_sim_replay(&recording).await?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::ChapterFacts { game, chapter }) => {
            let output = parity_dump_chapter_facts(game, chapter, &Env::process()).await?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::ParityDump(ParityDumpCommand::SkillRun { scenario_file }) => {
            let output = parity_dump_skill_run(&scenario_file, &Env::process()).await?;
            write_parity_output(&output)?;
            Ok(())
        }
        CliCommand::Serve(args) => run_serve(args).await,
    }
}

fn write_parity_output(output: &str) -> anyhow::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(output.as_bytes())
        .context("写入对拍 JSON 到标准输出失败")?;
    stdout.flush().context("刷新标准输出失败")?;
    Ok(())
}

async fn run_chapter_run_subcommand(args: &[String]) -> ExitCode {
    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal(signal_cancel).await;
    });

    let say = Arc::new(|line: &str| {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "{line}");
    });
    let warn = Arc::new(|message: &str| {
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "{message}");
    });

    let outcome = run_chapter_run(args, &Env::process(), &cancel, Some(say), Some(warn)).await;
    signal_task.abort();

    match outcome {
        Ok(result) => {
            let mut stdout = io::stdout().lock();
            if let Err(error) = writeln!(stdout, "{}", result.detail)
                .and_then(|()| writeln!(stdout, "{}", result.report_text))
                .and_then(|()| stdout.flush())
            {
                let _ = writeln!(io::stderr(), "写标准输出失败：{error}");
                return ExitCode::FAILURE;
            }
            if result.status == ChapterRunStatus::Done {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(message) => {
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::FAILURE
        }
    }
}
