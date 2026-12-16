mod pipeline;
mod tokenizer;

use orqis_protocol::{WorkerCommand, WorkerEvent};
use pipeline::{init_environment, save_png, Pipeline};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::time::Instant;

fn emit(ev: &WorkerEvent) {
    if let Ok(line) = serde_json::to_string(ev) {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn command_id(cmd: &WorkerCommand) -> String {
    match cmd {
        WorkerCommand::Ping { id }
        | WorkerCommand::Release { id }
        | WorkerCommand::Quit { id }
        | WorkerCommand::Generate { id, .. } => id.clone(),
    }
}

fn main() {
    let env = match init_environment() {
        Ok(env) => env,
        Err(err) => {
            emit(&WorkerEvent::Error {
                id: None,
                message: format!("{err:#}"),
            });
            std::process::exit(1);
        }
    };

    emit(&WorkerEvent::Ready {
        id: None,
        pid: std::process::id(),
    });

    let mut pipe: Option<Pipeline> = None;
    let stdin = io::stdin();
    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(err) => {
                emit(&WorkerEvent::Error {
                    id: None,
                    message: format!("stdin read error: {err}"),
                });
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }

        let cmd: WorkerCommand = match serde_json::from_str(&line) {
            Ok(c) => c,
            Err(err) => {
                emit(&WorkerEvent::Error {
                    id: None,
                    message: format!("invalid command JSON: {err}"),
                });
                continue;
            }
        };
        let rid = command_id(&cmd);

        match cmd {
            WorkerCommand::Ping { id } => {
                emit(&WorkerEvent::Pong {
                    id,
                    loaded: pipe.as_ref().map(|p| p.folder.clone()),
                });
            }
            WorkerCommand::Release { id } => {
                pipe = None;
                emit(&WorkerEvent::Released { id });
            }
            WorkerCommand::Quit { id } => {
                pipe = None;
                emit(&WorkerEvent::Bye { id });
                break;
            }
            WorkerCommand::Generate {
                id,
                model_dir,
                prompt,
                negative_prompt,
                width,
                height,
                steps,
                guidance,
                seed,
                out,
                metadata,
                options,
            } => {
                let res: anyhow::Result<(f64, f64, String)> = (|| {
                    let t0 = Instant::now();
                    let need_reload = match &pipe {
                        None => true,
                        Some(p) => {
                            p.folder != model_dir
                                || p.cpu_text_encoders != options.cpu_text_encoders
                        }
                    };
                    if need_reload {
                        emit(&WorkerEvent::Loading { id: id.clone() });
                        pipe = None;
                        pipe = Some(Pipeline::load(
                            &env,
                            &model_dir,
                            options.cpu_text_encoders,
                        )?);
                    }
                    let load_s = t0.elapsed().as_secs_f64();

                    let t1 = Instant::now();
                    let p = pipe.as_mut().expect("pipeline initialized");
                    let pixels = p.generate(
                        &prompt,
                        &negative_prompt,
                        width,
                        height,
                        steps,
                        guidance,
                        seed,
                        &options,
                        |step, steps_total| {
                            emit(&WorkerEvent::Progress {
                                id: id.clone(),
                                step,
                                steps: steps_total,
                            });
                        },
                    )?;
                    save_png(&pixels, width, height, Path::new(&out), &metadata)?;
                    let generate_s = t1.elapsed().as_secs_f64();
                    Ok((load_s, generate_s, p.device.clone()))
                })();

                match res {
                    Ok((load_s, generate_s, device)) => {
                        emit(&WorkerEvent::Done {
                            id,
                            path: out,
                            load_s,
                            generate_s,
                            device,
                        });
                    }
                    Err(err) => {
                        emit(&WorkerEvent::Error {
                            id: Some(rid),
                            message: format!("{err:#}"),
                        });
                    }
                }
            }
        }
    }
}
