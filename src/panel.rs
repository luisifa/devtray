//! Optional Qt desktop panel. The Python source is bundled into the binary.
use crate::{cli, config, form, tmux};
use std::io::Read;
use std::process::{Command, ExitCode};

pub fn launch(target: Option<&str>, toggle: bool) -> Result<(), String> {
    launch_mode(target, toggle, false, None)
}

pub fn quit() -> Result<(), String> {
    launch_mode(None, false, true, None)
}

fn launch_mode(
    target: Option<&str>,
    toggle: bool,
    quit: bool,
    mode: Option<&str>,
) -> Result<(), String> {
    let python = runtime()?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&python);
    let mut script = "import sys, types\n".to_string();
    for (name, source) in [
        ("quick_menu", include_str!("../ui/quick_menu.py")),
        (
            "resource_selection",
            include_str!("../ui/resource_selection.py"),
        ),
        ("resource_panel", include_str!("../ui/resource_panel.py")),
        ("git_panel", include_str!("../ui/git_panel.py")),
        ("panel_theme", include_str!("../ui/panel_theme.py")),
        (
            "keyboard_shortcuts",
            include_str!("../ui/keyboard_shortcuts.py"),
        ),
        (
            "shortcut_settings",
            include_str!("../ui/shortcut_settings.py"),
        ),
        (
            "interaction_feedback",
            include_str!("../ui/interaction_feedback.py"),
        ),
        (
            "service_alert_panel",
            include_str!("../ui/service_alert_panel.py"),
        ),
    ] {
        let encoded = serde_json::to_string(source).map_err(|e| e.to_string())?;
        script.push_str(&format!("_module = types.ModuleType('{name}')\nexec({encoded}, _module.__dict__)\nsys.modules['{name}'] = _module\n"));
    }
    script.push_str(include_str!("../ui/panel.py"));
    cmd.args(["-c", "import sys; exec(sys.stdin.buffer.read())"])
        .arg(exe)
        .arg(crate::config_path());
    if let Some(mode) = mode {
        cmd.args(["--mode", mode]);
    }
    if quit {
        cmd.arg("--quit");
    }
    if toggle {
        cmd.arg("--toggle");
    }
    if let Some(t) = target {
        cmd.args(["--target", t]);
    }
    crate::proc::spawn_detached_with_input(&mut cmd, script.into_bytes()).map_err(|e| e.to_string())
}

/// Resolve the same interpreter for startup capability checks and UI launches.
pub fn runtime() -> Result<String, String> {
    let python = std::env::var("DEVTRAY_PYTHON").unwrap_or_else(|_| "python3".into());
    let check = Command::new(&python)
        .args(["-c", "from PySide6 import QtWidgets, QtNetwork"])
        .output()
        .map_err(|e| format!("控制面板需要 Python 3 和 PySide6：{e}"))?;
    if !check.status.success() {
        return Err("控制面板需要 PySide6。Arch：sudo pacman -S pyside6；其他发行版请安装 Python 3 的 PySide6。CLI / 托盘仍可正常使用。".into());
    }
    Ok(python)
}

pub fn command(args: &[String]) -> ExitCode {
    let quit = args.iter().any(|s| s == "--quit");
    if !quit {
        crate::ensure_template(&crate::config_path());
    }
    let target = args
        .iter()
        .position(|s| s == "--target")
        .and_then(|i| args.get(i + 1));
    let mode = if args.iter().any(|s| s == "--menu") {
        Some("small")
    } else if let Some(i) = args.iter().position(|s| s == "--mode") {
        match args.get(i + 1).map(String::as_str) {
            Some(mode @ ("small" | "full")) => Some(mode),
            _ => {
                eprintln!("--mode 需要 small 或 full");
                return ExitCode::from(2);
            }
        }
    } else {
        None
    };
    match launch_mode(
        target.map(String::as_str),
        args.iter().any(|s| s == "--toggle"),
        quit,
        mode,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

pub fn data() -> ExitCode {
    let result = (|| -> Result<serde_json::Value, String> {
        let cfg = config::Config::load(&crate::config_path())?;
        let ctx = cli::Ctx {
            targets: cfg.targets()?,
        };
        let report = ctx.status_report();
        let mut value: serde_json::Value =
            serde_json::from_str(&cli::statuses_json(&report)).map_err(|e| e.to_string())?;
        if report.tmux_error.is_none() {
            for (value, target) in value["services"]
                .as_array_mut()
                .into_iter()
                .flatten()
                .zip(&ctx.targets)
            {
                value["port"] = serde_json::json!(target.service.port);
                value["ready"] = serde_json::json!(target.service.ready);
            }
        }
        value["config"] = serde_json::json!(crate::config_path());
        value["logs_dir"] = serde_json::json!(config::state_dir().join("logs"));
        value["tmux_available"] = serde_json::json!(crate::terminal::which("tmux"));
        value["retention"] = serde_json::json!({"archives": crate::logs::ARCHIVES, "max_bytes": crate::logs::MAX_BYTES});
        Ok(value)
    })();
    output(result)
}

pub fn service_config(spec: Option<&String>) -> ExitCode {
    output((|| {
        let ctx = cli::Ctx::load()?;
        let t = ctx.resolve(spec.ok_or("缺少目标")?)?;
        serde_json::to_value(form::Fields::from_target(t)).map_err(|e| e.to_string())
    })())
}

pub fn save_service() -> ExitCode {
    output((|| {
        let mut input = String::new();
        std::io::stdin()
            .take(1024 * 1024)
            .read_to_string(&mut input)
            .map_err(|e| e.to_string())?;
        let value: serde_json::Value = serde_json::from_str(&input).map_err(|e| e.to_string())?;
        let fields: form::Fields =
            serde_json::from_value(value["fields"].clone()).map_err(|e| e.to_string())?;
        let path = crate::config_path();
        crate::ensure_template(&path);
        let old = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let new = match value["mode"].as_str() {
            Some("add") => form::apply_add(&old, &fields)?,
            Some("edit") => form::apply_edit(&old, &fields)?,
            _ => return Err("未知保存模式".into()),
        };
        form::save_validated(&path, &new)?;
        Ok(serde_json::json!({"message":"配置已保存；运行中的服务需重启应用命令变更"}))
    })())
}

fn output(result: Result<serde_json::Value, String>) -> ExitCode {
    match result {
        Ok(value) => {
            use std::io::Write;
            let _ = writeln!(std::io::stdout(), "{value}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Preserve terminal access for interactive dev servers.
pub fn terminal(target: &config::Target, settings: &config::Settings) -> Result<(), String> {
    match tmux::snapshot_result() {
        Ok(snap) if snap.contains_key(&target.session) => {}
        Ok(_) => {
            return Err("此服务没有 tmux 会话；可先启动服务，或查看分类日志中的历史记录。".into());
        }
        Err(error) => {
            return Err(format!("无法确认服务状态（tmux 查询失败）：{error}"));
        }
    }
    let base = crate::terminal::resolve(&settings.terminal).ok_or("找不到终端程序")?;
    crate::terminal::spawn_in(&base, &tmux::attach_cmd(target))
}

pub fn terminal_command(spec: Option<&String>) -> ExitCode {
    let result = (|| {
        let cfg = config::Config::load(&crate::config_path())?;
        let ctx = cli::Ctx {
            targets: cfg.targets()?,
        };
        let target = ctx.resolve(spec.ok_or("缺少目标：devtray terminal <项目/服务>")?)?;
        terminal(target, &cfg.settings)?;
        Ok::<_, String>(format!("已打开 {} 的 tmux 实时终端", target.session))
    })();
    match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
