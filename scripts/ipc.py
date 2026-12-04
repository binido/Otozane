"""Sends JSON requests to otozaned. --expect-ok asserts that each request succeeds."""
import json, os, socket, sys
import tempfile
# Same lookup as protocol::socket_path in otozane-core.
path = os.environ.get("OTOZANE_SOCKET") or (
    os.path.join(os.environ["XDG_RUNTIME_DIR"], "otozane.sock") if "XDG_RUNTIME_DIR" in os.environ
    else os.path.join(tempfile.gettempdir(), "otozane-%d.sock" % os.getuid()))
requests = sys.argv[1:]
expect_ok = requests[:1] == ["--expect-ok"]
if expect_ok:
    requests.pop(0)
with socket.socket(socket.AF_UNIX) as s:
    if expect_ok:
        s.settimeout(10)
    s.connect(path)
    with s.makefile("rw") as f:
        for request in requests:
            f.write(request + "\n")
            f.flush()
            response = f.readline().strip()
            if expect_ok:
                if not response or json.loads(response).get("type") != "ok":
                    sys.exit(f"Unexpected reply to {request}: {response}")
            else:
                print(response)
