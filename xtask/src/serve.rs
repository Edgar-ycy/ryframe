//! `cargo serve` 的日常运行与打包入口。

use std::process::{Command, ExitCode};

const USAGE: &str = "用法：\n  cargo serve dev\n  cargo serve build [-r|--release] [--target <triple>]\n\n运行固定读取仓库根目录 config/app.toml；构建产物位于 target/<profile>/ryframe 或 target/<triple>/<profile>/ryframe。";

pub(crate) fn run_if_requested() -> Option<ExitCode> {
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() != Some("serve") {
        return None;
    }
    Some(run(arguments.collect()))
}

fn run(arguments: Vec<String>) -> ExitCode {
    let Some(action) = arguments.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let mut command = Command::new("cargo");
    command.current_dir(crate::workspace::root_dir());
    match action {
        "dev" if arguments.len() == 1 => {
            command.args(["run", "--locked", "-p", "ryframe", "--bin", "ryframe"]);
        }
        "build" => {
            command.args([
                "build",
                "--locked",
                "-p",
                "ryframe",
                "--features",
                "bin-worker,bin-migrate",
            ]);
            let mut index = 1;
            while let Some(argument) = arguments.get(index) {
                match argument.as_str() {
                    "-r" | "--release" => {
                        command.arg(argument);
                    }
                    "--target" => {
                        let Some(target) = arguments
                            .get(index + 1)
                            .filter(|value| !value.is_empty() && !value.starts_with('-'))
                        else {
                            eprintln!("--target 缺少目标三元组\n{USAGE}");
                            return ExitCode::FAILURE;
                        };
                        command.arg("--target").arg(target);
                        index += 1;
                    }
                    value if value.starts_with("--target=") && value.len() > "--target=".len() => {
                        command.arg(value);
                    }
                    value => {
                        eprintln!("不支持的构建参数：{value}\n{USAGE}");
                        return ExitCode::FAILURE;
                    }
                }
                index += 1;
            }
        }
        "--help" | "-h" | "help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    }
    match command.status() {
        Ok(status) => ExitCode::from(
            status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(1),
        ),
        Err(error) => {
            eprintln!("无法启动 cargo：{error}");
            ExitCode::FAILURE
        }
    }
}
