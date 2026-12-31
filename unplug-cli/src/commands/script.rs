use crate::args::script::*;

use crate::common::find_stage_file;
use crate::context::Context;
use anyhow::{Result, anyhow, bail};
use asm::diagnostics::{CompileOutput, Diagnostic};
use codespan_reporting::diagnostic::{Diagnostic as ReportDiagnostic, Label as ReportLabel};
use codespan_reporting::files::{Files, SimpleFile};
use codespan_reporting::term;
use codespan_reporting::term::termcolor::{ColorChoice, StandardStream};
use log::{error, info, warn};
use regex::Regex;
use std::fs::{self, File};
use std::io::BufWriter;
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;
use unplug::data::{Resource, Stage as StageId};
use unplug::globals::GlobalsBuilder;
use unplug_asm as asm;
use unplug_asm::assembler::ProgramAssembler;
use unplug_asm::diagnostics::DiagnosticCode;
use unplug_asm::lexer::Lexer;
use unplug_asm::parser::Parser;
use unplug_asm::program::Target;
use unplug_asm::span::Spanned;
use unplug_asm::writer::Options as WriterOptions;

const GLOBALS_NAME: &str = "globals";
const UNKNOWN_NAME: &str = "unknown";
const SCRIPT_EXTENSION: &str = "us";

fn make_writer_options(settings: &DisassembleSettings) -> WriterOptions {
    WriterOptions::new()
        .include_unused(!settings.no_unused)
        .max_columns(NonZeroU64::new(settings.max_columns))
}

/// The `script disassemble` CLI command.
fn command_disassemble(ctx: Context, args: DisassembleArgs) -> Result<()> {
    let mut ctx = ctx.open_read()?;
    let out = BufWriter::new(File::create(args.output)?);
    let file = find_stage_file(&mut ctx, &args.stage)?;
    let info = ctx.query_file(&file)?;

    info!("Reading script globals");
    let libs = ctx.read_globals()?.read_libs()?;

    info!("Disassembling {}", ctx.query_file(&file)?.name);
    let stage = ctx.read_stage_file(&libs, &file)?;
    let name = info.name.rsplit_once('.').unwrap_or((&info.name, "")).0;
    let program = asm::disassemble_stage(&stage, name)?;
    let options = make_writer_options(&args.settings);
    asm::write_program_with_options(&program, out, options)?;
    Ok(())
}

/// Gets the file name to use for a stage, including the extension.
///
/// This is designed so that when the files are sorted, globals is at the top, followed by the
/// regular stages, then the dev stages:
///
/// - Regular stages use "s{id}_{name}.us"
/// - Unnamed stages use "s{id}_unknown.us"
/// - Dev stages use "z{id}_{name}.us"
fn stage_filename(id: StageId) -> String {
    let name = if !id.title().starts_with("stage") {
        // Remove unimportant characters (e.g. "(debug)" -> "debug")
        static REMOVE_CHARS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"[^A-Za-z0-9\s\-]+").unwrap());
        let removed = REMOVE_CHARS.replace_all(id.title(), "");

        // Convert separators to underscores (e.g. "chibi-house" -> "chibi_house")
        static UNDERSCORE_CHARS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"[^A-Za-z0-9_]+").unwrap());
        UNDERSCORE_CHARS.replace_all(&removed, "_").into_owned()
    } else {
        UNKNOWN_NAME.to_owned()
    };
    if id.is_dev() {
        format!("z{:03}_{}.{}", i32::from(id), name, SCRIPT_EXTENSION).to_lowercase()
    } else {
        format!("s{:02}_{}.{}", i32::from(id), name, SCRIPT_EXTENSION).to_lowercase()
    }
}

/// The `script disassemble-all` CLI command.
pub fn command_disassemble_all(ctx: Context, args: DisassembleAllArgs) -> Result<()> {
    let mut ctx = ctx.open_read()?;
    fs::create_dir_all(&args.output)?;

    let libs_out_name = format!("{}.{}", GLOBALS_NAME, SCRIPT_EXTENSION);
    info!("Disassembling: globals.bin -> {libs_out_name}");
    let libs = ctx.read_globals()?.read_libs()?;
    let libs_out = Path::join(&args.output, libs_out_name);
    let libs_writer = BufWriter::new(File::create(libs_out)?);
    let libs_program = asm::disassemble_globals(&libs)?;
    let options = make_writer_options(&args.settings);
    asm::write_program_with_options(&libs_program, libs_writer, options.clone())?;

    for id in StageId::iter() {
        let out_name = stage_filename(id);
        info!("Disassembling: {} -> {}", id.file_name(), out_name);
        let stage = ctx.read_stage(&libs, id)?;
        let out_path = Path::join(&args.output, out_name);
        let writer = BufWriter::new(File::create(out_path)?);
        let program = asm::disassemble_stage(&stage, id.name())?;
        asm::write_program_with_options(&program, writer, options.clone())?;
    }
    Ok(())
}

/// Reports diagnostics from a compilation stage.
fn report_diagnostics<'f, F>(file: &'f F, diagnostics: &mut [Diagnostic])
where
    F: Files<'f, FileId = ()>,
{
    diagnostics.sort_by_key(Diagnostic::span);
    let writer = StandardStream::stderr(ColorChoice::Auto);
    let config = term::Config::default();
    let mut lock = writer.lock();
    let mut warnings: usize = 0;
    let mut errors: usize = 0;
    for diagnostic in diagnostics {
        let mut report = match diagnostic.code() {
            DiagnosticCode::Warning(_) => {
                warnings += 1;
                ReportDiagnostic::warning()
            }
            DiagnosticCode::Error(_) => {
                errors += 1;
                ReportDiagnostic::error()
            }
        };
        report =
            report.with_message(diagnostic.message()).with_code(format!("{}", diagnostic.code()));
        if let Some(note) = diagnostic.note() {
            report = report.with_notes(vec![note.to_owned()]);
        }
        let labels = diagnostic
            .labels()
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let range = Range::<usize>::try_from(l.span()).unwrap();
                let mut label = match i {
                    0 => ReportLabel::primary((), range),
                    _ => ReportLabel::secondary((), range),
                };
                if let Some(tag) = l.tag() {
                    label = label.with_message(tag);
                }
                label
            })
            .collect::<Vec<_>>();
        if !labels.is_empty() {
            report = report.with_labels(labels);
        }
        term::emit(&mut lock, &config, file, &report).unwrap();
    }
    let warnings_str = match warnings {
        2.. => format!("{warnings} warnings"),
        1 => "1 warning".to_owned(),
        0 => "".to_owned(),
    };
    let errors_str = match errors {
        2.. => format!("{errors} errors"),
        1 => "1 error".to_owned(),
        0 => "".to_owned(),
    };
    match (warnings, errors) {
        (0, 0) => (),
        (0, _) => error!("{errors_str} found"),
        (_, 0) => warn!("{warnings_str} found"),
        (_, _) => error!("{warnings_str} and {errors_str} found"),
    }
}

/// Checks the output of a compilation stage and pools diagnostics into a single list. If a result is available,
/// the result value will be returned, otherwise this will report all diagnostics and fail.
fn check_output<'f, F, T>(
    file: &'f F,
    diagnostics: &mut Vec<Diagnostic>,
    mut output: CompileOutput<T>,
) -> Result<T>
where
    F: Files<'f, FileId = ()>,
{
    if !output.diagnostics.is_empty() {
        diagnostics.append(&mut output.diagnostics);
    }
    output.result.ok_or_else(|| {
        report_diagnostics(file, diagnostics);
        anyhow!("script assembly failed")
    })
}

/// The `script assemble` CLI command.
fn command_assemble(ctx: Context, args: AssembleArgs) -> Result<()> {
    let mut ctx = if args.dry_run { None } else { Some(ctx.open_read_write()?) };

    let name = args.path.file_name().unwrap_or_default().to_string_lossy();
    info!("Parsing {}", name);
    let source = fs::read_to_string(&args.path)?;
    let file = SimpleFile::new(name, &source);
    let lexer = Lexer::new(&source);
    let parser = Parser::new(lexer);
    let mut diagnostics = vec![];
    let ast = check_output(&file, &mut diagnostics, parser.parse())?;

    info!("Assembling script");
    let program = check_output(&file, &mut diagnostics, ProgramAssembler::new(&ast).assemble())?;
    let compiled = check_output(&file, &mut diagnostics, asm::compile(&program))?;
    if !diagnostics.is_empty() {
        // Print warnings.
        report_diagnostics(&file, &mut diagnostics);
    }
    if compiled.target.is_none() {
        bail!("The script does not have a .globals or .stage directive");
    }

    if let Some(ctx) = ctx.as_mut() {
        let update = match compiled.target.as_ref().unwrap() {
            Target::Globals => {
                let libs = compiled.into_libs()?;
                let mut globals = ctx.read_globals()?;
                ctx.begin_update()
                    .write_globals(GlobalsBuilder::new().base(&mut globals).libs(&libs))?
            }
            Target::Stage(stage_name) => {
                let stage_id = StageId::find(stage_name)
                    .ok_or_else(|| anyhow!("Unknown stage \"{stage_name}\""))?;
                let libs = ctx.read_globals()?.read_libs()?;
                let mut stage = ctx.read_stage(&libs, stage_id)?;
                stage = compiled.into_stage(stage)?;
                ctx.begin_update().write_stage(stage_id, &stage)?
            }
        };
        info!("Updating game files");
        update.commit()?;
    } else {
        info!("Dry run: no game files updated");
    }
    Ok(())
}

/// The `script` CLI command.
pub fn command(ctx: Context, command: Subcommand) -> Result<()> {
    match command {
        Subcommand::Disassemble(args) => command_disassemble(ctx, args),
        Subcommand::DisassembleAll(args) => command_disassemble_all(ctx, args),
        Subcommand::Assemble(args) => command_assemble(ctx, args),
    }
}
