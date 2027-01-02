"""Exercise component lifecycles with isolated CLI processes and no model access."""
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
import time


def check(binary):
    with TemporaryDirectory() as tmp:
        home = Path(tmp).resolve()
        workspace = home / "state"
        workspace.mkdir(mode=0o700)
        env = {"HOME": str(home), "PATH": str(home)}
        args = [binary, "--workspace", str(workspace)]

        def cli(*command, prompt=None):
            result = subprocess.run(
                [*args, *command], env=env, cwd=home, capture_output=True,
                text=True, input=prompt, timeout=30,
            )
            assert result.returncode in (0, 2), (command, result.stderr)
            if result.returncode:
                assert result.stdout, (command, result.stderr)
                assert json.loads(result.stdout)["status"] == "error", command
            return result

        def run(*command):
            result = cli(*command)
            assert result.returncode == 0, (command, result.stdout)
            return json.loads(result.stdout)

        def change(*command):
            revision = run(*command)["revision"]
            assert type(revision) is int and revision > 0, (command, revision)
            return str(revision)

        def settings():
            return run("status")["memory"]["settings"]

        def hints():
            result = cli("hook", prompt=json.dumps({"prompt": "test the app"}))
            assert result.returncode == 0, result.stdout
            if not result.stdout.strip():
                return ""
            return json.loads(result.stdout)["hookSpecificOutput"]["additionalContext"]

        # Wait for our own listener so init never starts a second, detached service.
        digest = sha256(os.fsencode(workspace)).hexdigest()[:32]
        socket = Path(f"/tmp/bigsleep-{os.geteuid()}/{digest}.sock")
        service = subprocess.Popen([*args, "serve-workspace"], env=env, cwd=home)
        try:
            deadline = time.monotonic() + 10
            while not socket.is_socket():
                if service.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("Workspace service failed to start")
                time.sleep(0.01)
            run("init")
            run("register", "--defaults")

            # Seed a non-default value in the private fixture to detect silent resets.
            snapshot = workspace / "memory.json"
            fixture = json.loads(snapshot.read_text())
            fixture["settings"]["delivery"]["report"] = "evidence"
            snapshot.write_text(json.dumps(fixture))
            original = settings()
            delivery = original["delivery"]
            report = {"report": delivery["report"]}
            original_hints = hints()
            assert original_hints

            # Check keyword and project incompatibility separately.
            assert cli("merge", "delivery", "research").returncode == 2
            scoped = fixture["components"]["delivery"]
            scoped.update(id="scoped", project="demo", fields={"summary": scoped["fields"]["report"]})
            manifest = home / "scoped.json"
            manifest.write_text(json.dumps(scoped))
            run("register", str(manifest))
            assert cli("merge", "delivery", "scoped").returncode == 2
            run("unregister", "scoped")
            assert settings() == original

            split = ("split", "delivery", "--field", "report", "--into", "reports")
            barrier = Barrier(24, timeout=15)

            def compete(_):
                barrier.wait()
                return cli(*split)

            with ThreadPoolExecutor(barrier.parties) as pool:
                results = list(pool.map(compete, range(barrier.parties)))
            winners = [json.loads(r.stdout) for r in results if r.returncode == 0]
            assert len(winners) == 1, [r.stdout for r in results]
            split_revision = winners[0]["revision"]
            assert type(split_revision) is int and split_revision > 0
            separated = settings()
            assert separated == {
                **original, "delivery": {"verification": delivery["verification"]}, "reports": report,
            }
            assert run("get", "delivery") == delivery
            assert run("get", "reports") == report
            assert hints() == original_hints

            merged = change("merge", "delivery", "reports")
            assert settings() == original
            assert run("get", "reports") == report
            assert run("get", "delivery") == delivery
            assert hints() == original_hints
            # Reuse a retired name only with exactly the same field projection.
            assert cli("split","delivery","--field","verification","--into","reports").returncode == 2
            again = change(*split)
            assert settings() == separated and run("get","reports") == report
            run("undo", again)
            assert settings() == original
            run("undo", merged)
            assert settings() == separated
            assert run("get", "delivery") == delivery
            run("undo", str(split_revision))
            assert settings() == original
            assert run("get", "delivery") == delivery
            assert cli("undo", str(split_revision)).returncode == 2

            archived = change("archive", "delivery")
            assert settings() == {k: v for k, v in original.items() if k != "delivery"}
            assert not hints()
            restored = change("restore", "delivery")
            assert settings() == original
            assert hints() == original_hints
            run("undo", restored)
            assert "delivery" not in settings() and not hints()
            run("undo", archived)
            assert settings() == original
            assert run("get", "delivery") == delivery
            assert hints() == original_hints
            run("pin", "research")
            assert "research" in run("status")["memory"]["pinned"]

            # No conversations or model binary exist in this home. Scheduled housekeeping
            # must still distinguish unused components from pinned or recently read ones.
            for name in ("unused", "recent"):
                scoped["id"] = name
                manifest.write_text(json.dumps(scoped))
                run("register", str(manifest))
            run("enable", "codex")
            fixture = json.loads(snapshot.read_text())
            for name in ("unused", "recent", "research"):
                fixture["lifecycle"]["since"][name] = int(time.time()) - 91 * 86400
            snapshot.write_text(json.dumps(fixture))
            run("get", "recent")
            before = settings()
            assert run("maintain", "--dry-run")["eligible"] == ["unused"]
            assert settings() == before
            result = run("run", "--scheduled")
            assert result["status"] == "no_new_input"
            assert len(result["maintenance"]["archived"]) == 1
            assert settings() == {k: v for k, v in before.items() if k != "unused"}
            assert cli("get", "unused").returncode == 2
            change("restore", "unused")
            assert run("maintain")["archived"] == []
            assert settings() == before
            print("24 split requests, one commit. Merge, aliases, scope, undo and idle archive passed.")
        finally:
            service.terminate()
            service.wait(5)
            socket.unlink(missing_ok=True)
            socket.with_suffix(".owner").unlink(missing_ok=True)


if __name__ == "__main__":
    check(str(Path(sys.argv[1]).resolve()))
