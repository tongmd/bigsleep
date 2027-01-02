"""Exercise real BigSleep processes with an isolated home and a deterministic model double."""
from concurrent.futures import ThreadPoolExecutor
import json
from hashlib import sha256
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
        workspace.mkdir(mode=0o700)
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
lines=sys.stdin.read().splitlines()
data=json.loads(lines[-1])
time.sleep(0.2)
ids=[r["id"] for r in data["records"]]
answer={{"findings":[{{"component":"delivery","field":"verification","option":"user_flow","signal":"repeated_preference","evidence":ids}}]}}
answer["structure"]=[]
if "editor" in data["components"]:
    op={{"action":"split","component":"editor","fields":["layout"],"other":"","evidence":ids}}
    if "editor-layout" in data["components"]:
        op.update(action="merge",other="editor-layout",fields=[])
    if "Independently audit" in lines[0] and "decline" in data["components"]:
        answer={{"findings":[],"structure":[]}}
    else:
        answer={{"findings":[],"structure":[op]}}
Path("result.json").write_text(json.dumps(answer))
print(json.dumps({{"type":"turn.completed"}}))
""")
        fake.chmod(0o700)
        now = int(time.time())
        inputs = [{"session_id": str(i), "ts": now - 30 + i, "text": text} for i, text in enumerate(
            ["Verify in the actual app", "Try the feature on my device", "password test-only"])]
        (home / ".codex/history.jsonl").write_text("".join(json.dumps(r) + "\n" for r in inputs))
        socket = Path(f"/tmp/bigsleep-{os.geteuid()}/{sha256(os.fsencode(workspace)).hexdigest()[:32]}.sock")
        service = subprocess.Popen([*args, "serve-workspace"], env=env,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 10
            while not socket.is_socket():
                if service.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("Workspace service failed to start")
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
            # Test both model passes, including disagreement and the 30-day cooldown.
            inputs.append({"session_id":"third","ts":now-20,"text":"Separate formatting from length"})
            (home / ".codex/history.jsonl").write_text("".join(json.dumps(r) + "\n" for r in inputs))
            template = Path(__file__).resolve().parents[1] / "components/conversation.json"
            definition = json.loads(template.read_text())
            for name in ("editor","decline"):
                definition["id"] = name
                manifest = home / (name+".json")
                manifest.write_text(json.dumps(definition))
                run("register",str(manifest))
            rejected = run("run", "--reassess")
            assert rejected["structure_candidate"] and not rejected["structure_agreed"]
            assert "editor-layout" not in run("status")["memory"]["settings"]
            run("unregister","decline")
            preview = run("run","--dry-run","--reassess")
            assert preview["structure"]["operation"]["action"] == "split"
            assert not run("log")["structure"]
            split = run("run","--reassess")
            assert split["structure"]["automatic"] and split["applied"] == 1
            assert run("get","editor-layout") == {"layout":"adaptive"}
            assert run("get","editor") == {"detail":"adaptive","layout":"adaptive"}
            assert run("run","--reassess")["applied"] == 0
            # Advance an isolated fixture's lifecycle clock only.
            snapshot = workspace / "memory.json"
            state = json.loads(snapshot.read_text())
            state["lifecycle"]["events"][-1]["at"] = now - 31*86400
            snapshot.write_text(json.dumps(state))
            merged = run("run","--reassess")
            assert merged["structure"]["operation"]["action"] == "merge"
            assert merged["structure"]["automatic"] and merged["applied"] == 1
            assert "editor-layout" not in run("status")["memory"]["settings"]
            assert run("get","editor-layout") == {"layout":"adaptive"}
            run("undo",str(merged["structure"]["revision"]))
            assert "editor-layout" in run("status")["memory"]["pinned"]
            print("48 concurrent jobs, one commit. Preview, scope, rollback, model disagreement, split, cooldown and merge passed.")
        finally:
            service.terminate()
            service.wait(5)
            socket.unlink(missing_ok=True)
            socket.with_suffix(".owner").unlink(missing_ok=True)


if __name__ == "__main__":
    check(str(Path(sys.argv[1]).resolve()))
