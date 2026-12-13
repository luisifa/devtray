"""list-panes failure must surface tmux_error and must not rebuild services."""
import json
import os
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BINARY = os.environ.get("DEVTRAY_TEST_BINARY", str(ROOT / "target/debug/devtray"))


def main():
    with tempfile.TemporaryDirectory(prefix="devtray-tmux-fail-") as tmp:
        root = Path(tmp)
        bindir = root / "bin"
        bindir.mkdir()
        log = root / "tmux.log"
        tmux = bindir / "tmux"
        tmux.write_text(
            "#!/bin/sh\n"
            'printf "%s\\n" "$*" >> "$DEVTRAY_TMUX_LOG"\n'
            'if [ "$DEVTRAY_TEST_DUPLICATE" = 1 ]; then\n'
            '  [ "$1" != "list-panes" ] || exit 0\n'
            '  [ "$1" != "new-session" ] || echo "duplicate session: devtray-app-web" >&2\n'
            "  exit 1\n"
            "fi\n"
            'if [ "$1" = "list-panes" ]; then\n'
            '  echo "error connecting to /tmp/tmux-test/default (Operation not permitted)" >&2\n'
            "  exit 1\n"
            "fi\n"
            'echo "unexpected tmux: $*" >&2\n'
            "exit 1\n"
        )
        tmux.chmod(0o755)
        config = root / "config.toml"
        config.write_text(
            "[[project]]\n"
            'name = "app"\n'
            "[[project.service]]\n"
            'name = "web"\n'
            f'cwd = "{root}"\n'
            f'log_file = "{root / "service.log"}"\n'
            'cmd = "true"\n'
            "autostart = true\n"
        )
        env = dict(os.environ)
        env["PATH"] = str(bindir) + os.pathsep + env.get("PATH", "")
        env["DEVTRAY_CONFIG"] = str(config)
        env["DEVTRAY_TMUX_LOG"] = str(log)
        env["XDG_STATE_HOME"] = str(root / "state")
        env["XDG_CONFIG_HOME"] = str(root / "config-home")

        status = subprocess.run(
            [BINARY, "status", "--json"],
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )
        assert status.returncode != 0, status.stdout + status.stderr
        body = json.loads(status.stdout)
        assert body["services"] == [], body
        assert "Operation not permitted" in body["tmux_error"], body
        assert "not_started" not in status.stdout
        for action in ("start", "stop", "restart"):
            result = subprocess.run(
                [BINARY, action, "app/web"], env=env, capture_output=True, text=True
            )
            assert result.returncode != 0, result
            assert "Operation not permitted" in result.stderr, result
        calls = log.read_text() if log.exists() else ""
        assert all(cmd.startswith("list-panes ") for cmd in calls.splitlines()), calls

        payload = (
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {"name": "devtray_status", "arguments": {}},
                }
            )
            + "\n"
        )
        mcp = subprocess.run(
            [BINARY, "mcp"],
            input=payload,
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )
        assert mcp.returncode == 0, mcp.stderr
        result = json.loads(mcp.stdout)
        text = json.loads(result["result"]["content"][0]["text"])
        assert text["services"] == [], text
        assert "Operation not permitted" in text["tmux_error"], text
        assert "不要启动或重启" in text["advice"], text
        assert result["result"].get("isError") is not True
        calls = log.read_text()
        assert "new-session" not in calls and "kill-session" not in calls, calls
        service_log = root / "service.log"
        service_log.write_text("existing service output\n")
        duplicate = subprocess.run(
            [BINARY, "start", "app/web"],
            env=dict(env, DEVTRAY_TEST_DUPLICATE="1"),
            capture_output=True,
            text=True,
        )
        assert duplicate.returncode != 0 and "duplicate session" in duplicate.stderr, duplicate
        assert service_log.read_text() == "existing service output\n"
        assert "kill-session" not in log.read_text()
        print("PASS: list-panes failure is tmux_error and does not rebuild")


if __name__ == "__main__":
    main()
