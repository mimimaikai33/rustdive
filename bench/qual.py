import json, subprocess, sys, time

# Goals and candidate labels are German because they are the spoken commands
# and the real German UI labels that were measured. They are input, not prose:
# translating them changes the token counts and therefore the latency column.
CASES = [
  ("open notes",      ["Safari","Notizen","Mail"], 1),
  ("notizen oeffnen", ["Safari","Notizen","Mail"], 1),
  ("Mail oeffnen",    ["Safari","Notizen","Mail"], 2),
  ("close this window", ["Schliessen","Minimieren","Suche"], 0),
  ("search for invoices", ["Suche","Neu","Ablage"], 0),
  ("neues dokument anlegen", ["Suche","Neu","Ablage"], 1),
  ("open the calendar", ["Safari","Notizen","Kalender","Mail"], 2),
  ("speichere die datei", ["Speichern","Abbrechen","Drucken"], 0),
]

PROMPT = """Pick the index that matches the goal. Answer with the digit only.
Goal: {g}
{nodes}"""

def ask_ollama(goal, nodes):
    body = json.dumps({
      "model":"qwen3:1.7b","stream":False,"think":False,
      "messages":[{"role":"user","content":PROMPT.format(g=goal, nodes="\n".join(f"{i} {n}" for i,n in enumerate(nodes)))}],
      "format":{"type":"string","enum":[str(i) for i in range(len(nodes))]},
      "options":{"temperature":0,"num_predict":8}})
    t=time.time()
    out=subprocess.run(["curl","-s","--max-time","40","-X","POST","http://127.0.0.1:11434/api/chat",
        "-H","Content-Type: application/json","-d",body],capture_output=True,text=True).stdout
    ms=(time.time()-t)*1000
    try: c=json.loads(out)["message"]["content"].strip().strip('"')
    except Exception: c="?"
    return c, ms

def ask_spark(goal, nodes):
    body = json.dumps({
      "model":"Qwen4-35B-A3B","max_tokens":4,"temperature":0,
      "messages":[{"role":"user","content":PROMPT.format(g=goal, nodes="\n".join(f"{i} {n}" for i,n in enumerate(nodes)))}],
      "grammar":'root ::= ' + " | ".join(f'"{i}"' for i in range(len(nodes))),
      "chat_template_kwargs":{"enable_thinking":False}})
    t=time.time()
    out=subprocess.run(["curl","-s","--max-time","40","-X","POST","http://100.105.13.60:8000/v1/chat/completions",
        "-H","Content-Type: application/json","-d",body],capture_output=True,text=True).stdout
    ms=(time.time()-t)*1000
    try: c=json.loads(out)["choices"][0]["message"]["content"].strip()
    except Exception: c="?"
    return c, ms

for name, fn in (("OLLAMA qwen3:1.7b", ask_ollama), ("SPARK Qwen4-35B-A3B", ask_spark)):
    ok=0; times=[]
    print(f"=== {name} ===")
    for goal, nodes, want in CASES:
        got, ms = fn(goal, nodes)
        times.append(ms)
        good = got == str(want)
        ok += good
        print(f"  {'OK ' if good else 'FAIL'} got={got!r} want={want} {ms:6.0f} ms  {goal!r}")
    print(f"  -> {ok}/{len(CASES)} correct, median {sorted(times)[len(times)//2]:.0f} ms")
