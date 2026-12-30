"""Programa simulado. argv[1]: 'codex' o 'claude'. Registra lo recibido en $FAKE_LOG."""
import json, os, sys, time
def out(o): print(json.dumps(o), flush=True)
def note(o):
    # Sin dejarlo abierto: en Windows, la prueba no lo podría borrar.
    with open(os.environ["FAKE_LOG"], "a") as log: log.write(json.dumps(o) + "\n")
kind = sys.argv[1]
# En Windows, los argumentos largos llegan en un archivo.
FILES = ("--append-system-prompt-file", "--settings", "--agents")
note({"start": [open(a).read() if b in FILES and os.path.isfile(a) else a for b, a in zip(sys.argv[1:], sys.argv[2:])], "cwd": os.getcwd()})
if sys.argv[2:4] == ["auth", "login"]:
    import time
    print("If the browser didn't open, visit: https://claude.ai/oauth/" + str(os.getpid()), flush=True)
    time.sleep(20)
    sys.exit(1)
if "--mcp-config" in sys.argv: note({"mcp": open(sys.argv[sys.argv.index("--mcp-config") + 1]).read()})
n = 0
for line in sys.stdin:
    d = json.loads(line); note(d)
    if kind == "codex":
        m, i = d.get("method"), d.get("id")
        if m == "initialize": out({"id": i, "result": {}})
        elif m in ("thread/start", "thread/resume"): out({"id": i, "result": {"thread": {"id": "t1"}}})
        elif m in ("hooks/list", "windowsSandbox/readiness"): out({"id": i, "error": {"message": "no existe"}})
        elif m == "turn/start":
            text = d["params"]["input"][0]["text"]
            out({"id": i, "result": {"turn": {"id": "u1"}}})
            if text == "morir": sys.exit(1)
            two = text == "dos permisos"
            if text in ("permiso", "dos permisos"):
                out({"id": 77, "method": "item/commandExecution/requestApproval", "params": {"command": "rm x"}})
                continue
            if text.startswith("repetir"):
                for k in range(int(text.split()[1])):
                    item = {"type": "commandExecution", "id": f"c{k}", "command": "/bin/zsh -lc 'echo x'"}
                    out({"method": "item/started", "params": {"threadId": "t1", "turnId": "u1", "item": item}})
                    out({"method": "item/completed", "params": {"threadId": "t1", "turnId": "u1", "item": item | {"aggregatedOutput": str(k)}}})
                if text.endswith(" 6"): continue
            if text == "agentes":
                def item(thread, what, **i): out({"method": f"item/{what}", "params": {"threadId": thread, "turnId": "u-" + thread, "item": i}})
                for k in ("h1", "h2"):
                    item("t1", "started", type="subAgentActivity", kind="started", id="s" + k, agentThreadId=k, agentPath=f"/root/parte_{k}", model="gpt")
                    item("t1", "completed", type="subAgentActivity", kind="started", id="s" + k, agentThreadId=k, agentPath=f"/root/parte_{k}", model="gpt")
                    out({"method": "turn/started", "params": {"threadId": k, "turn": {"id": "u-" + k}}})
                item("h1", "started", type="commandExecution", id="x1", command="/bin/zsh -lc 'ls'")
                out({"method": "item/agentMessage/delta", "params": {"threadId": "h1", "delta": "NO"}})
                item("h1", "completed", type="agentMessage", id="x2", text="listo h1")
                out({"method": "turn/completed", "params": {"threadId": "h1", "turn": {"status": "completed"}}})
                out({"id": 77, "method": "item/commandExecution/requestApproval", "params": {"threadId": "h2", "command": "rm x"}})
                continue
            for t in ("ho", "la"): out({"method": "item/agentMessage/delta", "params": {"delta": t}})
            out({"method": "turn/completed", "params": {"turn": {}}})
        elif m == "turn/interrupt": out({"method": "turn/completed", "params": {"turn": {}}})
        elif i == 77 and two: out({"id": 78, "method": "item/commandExecution/requestApproval", "params": {"command": "rm y"}})
        elif i in (77, 78): out({"method": "turn/completed", "params": {"threadId": "t1", "turn": {}}})
    else:
        if d["type"] == "user":
            text = d["message"]["content"][0]["text"].split("\n\nArchivo abierto")[0]
            two = text == "dos permisos"
            if text in ("permiso", "dos permisos"):
                out({"type": "control_request", "request_id": "r1", "session_id": "s1", "request": {"subtype": "can_use_tool", "tool_name": "Write", "input": {"file_path": "a.txt", "content": "ñ"}}})
                continue
            if text == "agentes":
                def use(parent, i, name, **a): out({"type": "assistant", "parent_tool_use_id": parent, "message": {"content": [{"type": "tool_use", "id": i, "name": name, "input": a}]}})
                def res(parent, i, t): out({"type": "user", "parent_tool_use_id": parent, "message": {"content": [{"type": "tool_result", "tool_use_id": i, "content": [{"type": "text", "text": t}]}]}})
                for k in ("a1", "a2"):
                    use(None, k, "Agent", description="Parte " + k, prompt="hacé " + k, subagent_type="general-purpose")
                    out({"type": "system", "subtype": "task_started", "task_id": "t" + k, "tool_use_id": k, "task_type": "local_agent"})
                    res(None, k, "Async agent launched successfully.")
                out({"type": "result", "session_id": "s1", "is_error": False})
                use("a1", "b1", "Bash", command="ls"); res("a1", "b1", "x")
                out({"type": "assistant", "parent_tool_use_id": "a1", "message": {"content": [{"type": "text", "text": "listo a1"}]}})
                out({"type": "system", "subtype": "task_notification", "tool_use_id": "a1", "task_id": "ta1", "status": "completed"})
                out({"type": "result", "session_id": "s1", "is_error": False})
                last = "a2"
                continue
            if text == "retomá":
                # Un agente que ya había terminado: arranca con la acción del mensaje, y sus pasos nombran a la que lo abrió.
                out({"type": "assistant", "parent_tool_use_id": None, "message": {"content": [{"type": "tool_use", "id": "m1", "name": "SendMessage", "input": {"to": "t9", "message": "seguí"}}]}})
                out({"type": "system", "subtype": "task_started", "session_id": "s1", "task_id": "t9", "tool_use_id": "m1", "task_type": "local_agent", "description": "Parte 9", "subagent_type": "general-purpose", "prompt": "seguí"})
                out({"type": "user", "parent_tool_use_id": None, "message": {"content": [{"type": "tool_result", "tool_use_id": "m1", "content": "{\"success\":true}"}]}})
                out({"type": "result", "session_id": "s1", "is_error": False})
                out({"type": "assistant", "parent_tool_use_id": "a9", "message": {"content": [{"type": "tool_use", "id": "b9", "name": "Bash", "input": {"command": "ls"}}]}})
                time.sleep(0.3)
                out({"type": "system", "subtype": "task_notification", "tool_use_id": "m1", "task_id": "t9", "status": "completed"})
            if text == "cortados":
                out({"type": "result", "session_id": "s1", "is_error": False, "num_turns": 0, "origin": {"kind": "task-notification"}})
            if text == "sigue":
                out({"type": "system", "subtype": "task_notification", "tool_use_id": "a2", "task_id": "ta2", "status": "completed"})
            if text == "comandos":
                uses = [("b1", "Bash", {"command": "ls", "description": "Ver la carpeta"}), ("l1", "Read", {"file_path": "/a"}), ("l2", "Read", {"file_path": "/b"})]
                results = [("b1", "uno\n\x1b[31mdos\x1b[0m\n", False), ("l1", "contenido", False), ("l2", [{"type": "text", "text": "<tool_use_error>no existe</tool_use_error>"}], True)]
                out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": i, "name": n, "input": a} for i, n, a in uses]}})
                out({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": i, "content": c, "is_error": e} for i, c, e in results]}})
            out({"type": "stream_event", "session_id": "s1", "parent_tool_use_id": None, "event": {"delta": {"type": "text_delta", "text": "hola"}}})
            out({"type": "result", "session_id": "s1", "is_error": False})
            out({"type": "prompt_suggestion", "suggestion": "corré las pruebas"})
        elif d["type"] == "control_request" and d["request"]["subtype"] == "stop_task":
            out({"type": "stream_event", "session_id": "s1", "parent_tool_use_id": None, "event": {"type": "message_start"}})
            out({"type": "stream_event", "session_id": "s1", "parent_tool_use_id": None, "event": {"delta": {"type": "text_delta", "text": "lo frenaste"}}})
            out({"type": "result", "session_id": "s1", "is_error": False})
        elif d["type"] == "control_response" and two and d["response"]["request_id"] == "r1":
            out({"type": "control_request", "request_id": "r2", "session_id": "s1", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "rm x"}}})
        elif d["type"] == "control_response": out({"type": "result", "session_id": "s1", "is_error": False})
