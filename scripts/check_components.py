"""Exercise real slowMM processes with an isolated home and a deterministic model double."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def check(binary):
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp).resolve()
        (home / ".codex").mkdir()
        workspace = home / "state"
        args = [binary, "--workspace", str(workspace)]
        env = {"HOME": str(home), "PATH": str(home) + os.pathsep + os.environ["PATH"]}

        def call(*command, prompt=None):
            return subprocess.check_output(
                [*args, *command], env=env, text=True, input=prompt, timeout=30
            ).strip()

        def run(*command):
            return json.loads(call(*command))

        def hook(text):
            return call("hook", prompt=json.dumps({"prompt": text}))

        # The fixture answers from the schema only. Nothing reaches the user's model account.
        fake = home / "codex"
        fake.write_text(f"""#!{sys.executable}
from pathlib import Path
import json,sys,time
data=json.loads(sys.stdin.read().splitlines()[-1])
time.sleep(0.2)
ids=[r["id"] for r in data["records"]]
answer={{"findings":[{{"component":"delivery","field":"verification","option":"user_flow","signal":"repeated_preference","evidence":ids}}]}}
Path("result.json").write_text(json.dumps(answer))
print(json.dumps({{"type":"turn.completed"}}))
""")
        fake.chmod(0o700)
        now = int(time.time())
        inputs = [{"session_id": str(i), "ts": now - 30 + i, "text": text} for i, text in enumerate(
            ["Verify in the actual app", "Try the feature on my device", "password test-only"])]
        (home / ".codex/history.jsonl").write_text("".join(json.dumps(r) + "\n" for r in inputs))
        service = subprocess.Popen([*args, "serve-workspace"], env=env,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            for _ in range(100):
                if (workspace / "slowmm.redb").exists():
                    break
                time.sleep(0.01)
            run("init")
            assert run("run")["status"] == "inactive"
            run("register", "--defaults")
            run("enable", "codex")
            assert not hook("test the app")
            preview = run("run", "--dry-run")
            assert preview["records"] == 2 and preview["changes"][0]["to"] == "user_flow"
            assert not run("log")["runs"]
            with ThreadPoolExecutor(24) as pool:
                results = list(pool.map(lambda _: run("run", "--scheduled"), range(48)))
            applied = [r for r in results if r["status"] == "completed"]
            assert len(applied) == 1 and applied[0]["applied"] == 1
            assert all(r["status"] in {"completed", "already_checked", "busy"} for r in results)
            assert run("get", "delivery")["verification"] == "user_flow"
            assert "end-to-end" in hook("test the app") and not hook("Tell a joke")
            assert run("run")["status"] in {"no_new_input", "already_checked"}
            assert not any(r["text"] in (workspace / "memory.json").read_text() for r in inputs)
            run("undo", str(applied[0]["revision"]))
            assert not hook("test the app")
            assert run("get", "delivery")["verification"] == "adaptive"
            run("unregister","delivery")
            assert "delivery" not in run("status")["memory"]["settings"]
            print("48 concurrent jobs, one commit. Preview, scope, repeat, rollback and removal passed.")
        finally:
            service.terminate()
            service.wait(5)


if __name__ == "__main__":
    check(str(Path(sys.argv[1]).resolve()))
