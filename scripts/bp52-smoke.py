#!/usr/bin/env python3
"""Exercise signed BP-52 HTTP intake and worker execution with disposable Postgres.

Set CERAG_TEST_POSTGRES to the connection string of a disposable database and pass
the compiled cerag executable. The model, provider deliveries, and repositories are
local fixtures. No requests go to GitHub, Slack, or a hosted model.
"""
import argparse
import contextlib
import hashlib
import hmac
import http.server
import json
import os
import pathlib
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

parser = argparse.ArgumentParser()
parser.add_argument("binary")
args = parser.parse_args()
if not os.environ.get("CERAG_TEST_POSTGRES"):
    parser.error("set CERAG_TEST_POSTGRES to a disposable database")
tenant = "bp52-smoke-" + uuid.uuid4().hex

class Model(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        prompt = json.loads(request["messages"][-1]["content"])
        assert "Update README" in prompt["task"], prompt
        state = prompt["status"]["run"]["state"]
        if state == "plan":
            reply = {"op":"plan","args":{"paths":["README.md"]}}
        elif state == "edit":
            reply = {"op":"no_change","args":{"reason":"The requested README is already present"}}
        else:
            raise ValueError(state)
        data = json.dumps({"choices":[{"message":{"content":json.dumps(reply)}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Length",str(len(data)))
        self.end_headers()
        self.wfile.write(data)

def git(repo, *argv):
    subprocess.run(["git","-C",repo,*argv], check=True, stdout=subprocess.DEVNULL)

def make_repo(root, name, level):
    repo = root/name
    repo.mkdir()
    git(repo, "init", "-q", "-b", "main")
    git(repo, "config", "user.name", "CERAG test")
    git(repo, "config", "user.email", "test@example.invalid")
    (repo/"README.md").write_text("# Tested README\n")
    (repo/".cerag.yaml").write_text(f"change:\n  enabled: true\n  autonomy: {level}\n  allowed_task_categories: [docs]\n")
    git(repo,"add",".")
    git(repo,"commit","-qm","initial")
    return {"checkout":str(repo),"branch":"main","team":"docs","writers":["tester"],"categories":{"docs":["README.md"]}}

def request(url, data=None, headers=None):
    req = urllib.request.Request(url,data=data,headers=headers or {})
    try:
        with urllib.request.urlopen(req,timeout=3) as response:
            return response.status,response.read().decode()
    except urllib.error.HTTPError as error:
        return error.code,error.read().decode()

def sign(data):
    return hmac.new(b"local-smoke-secret",data,hashlib.sha256).hexdigest()

def slack(base, repository, delivery):
    stamp = str(int(time.time()))
    data = urllib.parse.urlencode({
        "team_id":"T1","user_id":"U1","trigger_id":delivery,"command":"/cerag",
        "text":f"run {repository} docs Update README",
    }).encode()
    return request(f"{base}/intake/{tenant}/slack", data, {
        "X-Slack-Request-Timestamp":stamp, "X-Slack-Signature":"v0="+sign(f"v0:{stamp}:".encode()+data),
    })

with tempfile.TemporaryDirectory(prefix="cerag-bp52-http-") as folder, contextlib.ExitStack() as stack:
    root = pathlib.Path(folder)
    home = root/"home"
    (home/"policy").mkdir(parents=True)
    model = http.server.ThreadingHTTPServer(("127.0.0.1",0),Model)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    stack.callback(model.server_close)
    with socket.socket() as bind:
        bind.bind(("127.0.0.1",0))
        port = bind.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    repos = {"acme/a3":make_repo(root,"good","A3"),"acme/a2":make_repo(root,"denied","A2"),
             "acme/disabled":make_repo(root,"disabled","A3")}
    pilot = {"repositories":{name:{"opt_in":{"owners":["tester"],"recorded_at":"fixture",
              "reference":"test opt-in"},"task_categories":["docs"],"max_open_agent_prs":1,
              "max_open_per_reviewer":1} for name in repos}}
    (home/"policy"/"write-pilot.json").write_text(json.dumps(pilot))
    settings = root/"settings.json"
    settings.write_text(json.dumps({
        "listen":f"127.0.0.1:{port}","public_url":base,"postgres_env":"CERAG_TEST_POSTGRES",
        "model_url":f"http://127.0.0.1:{model.server_port}","model":"fixture","production":False,
        "tenants":{tenant:{"github_secret_env":"BP52_SMOKE_SECRET",
        "slack_secret_env":"BP52_SMOKE_SECRET","github":{"17":{"12":"tester"}},
        "slack":{"T1":{"U1":"tester"}},"repositories":repos,"concurrency":2,
        "open_per_team":2,"drafts_per_hour":3}},
    }))
    children = []
    def close():
        for process in children:
            process.terminate()
            process.wait(timeout=5)
    stack.callback(close)
    env = os.environ | {"CERAG_HOME":str(home),"BP52_SMOKE_SECRET":"local-smoke-secret"}
    def start(command):
        log = stack.enter_context((root/f"{command}.log").open("w+"))
        process = subprocess.Popen([args.binary,"background",command,str(settings)],env=env,stdout=log,stderr=log)
        children.append(process)
        return log
    def link(reply):
        status, data = reply
        assert status == 200,(status,data)
        return json.loads(data)["text"].split()[-1]
    serve_log = start("serve")
    for _ in range(300):
        if children[0].poll() is not None:
            serve_log.seek(0)
            raise RuntimeError(f"CERAG intake failed to start: {serve_log.read()}")
        try:
            request(base + "/invalid")
            break
        except urllib.error.URLError:
            time.sleep(0.1)
    else:
        serve_log.seek(0)
        raise RuntimeError(f"CERAG intake did not begin listening: {serve_log.read()}")
    payload = {"action":"created","installation":{"id":17},"sender":{"id":12,"type":"User"},
        "issue":{"number":33,"title":"Update README"},"repository":{"full_name":"acme/a3"},
        "comment":{"body":"/cerag run docs","id":22,"user":{"id":12}}}
    data = json.dumps(payload).encode()
    github_headers = {"X-GitHub-Event":"issue_comment","X-Hub-Signature-256":"sha256="+sign(data)}
    gh_status, gh_data = request(base+f"/intake/{tenant}/github", data, github_headers)
    assert gh_status == 202,(gh_status, gh_data)
    assert request(base+f"/intake/{tenant}/github", data, github_headers) == (gh_status, gh_data)
    github = json.loads(gh_data)["url"]
    slack_url = link(slack(base,"acme/a3","good-slack"))
    assert link(slack(base,"acme/a3","good-slack")) == slack_url
    assert slack(base,"acme/a2","denied-slack")[0] == 403
    stopped = link(slack(base,"acme/disabled","disabled-slack"))
    (home/"policy"/"write-disabled.json").write_text(json.dumps({"repositories":{tenant:["acme/disabled"]}}))
    worker_log = start("worker")
    try:
        outcomes = [(github,"no_change"),(slack_url,"no_change"),(stopped,"blocked")]
        for url, state in outcomes:
            for attempt in range(120):
                _, page = request(url)
                if f"&quot;state&quot;: &quot;{state}&quot;" in page or f'"state": "{state}"' in page:
                    break
                if '"state": "failed"' in page:
                    raise AssertionError((state,page))
                time.sleep(0.25)
            else:
                raise AssertionError((state,page))
        assert len(list((home/"runs").glob("*/manifest.json"))) == 2
        print("PASS signed GitHub and Slack HTTP intake, duplicate delivery, A2 refusal, write-switch refusal, and two durable worker no-change runs")
    except BaseException:
        for log in [serve_log, worker_log]:
            log.seek(0)
            print(log.read())
        for journal in (home/"runs").glob("*/events.jsonl"):
            print(journal.name, journal.read_text()[-6000:])
        raise
