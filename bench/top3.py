import json, subprocess, time, re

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
  ("mach das fenster kleiner", ["Schliessen","Minimieren","Suche"], 1),
  ("zeig mir die ablage", ["Suche","Neu","Ablage"], 2),
]

P = """Which UI elements could complete the goal? List the 3 best indices, best first, separated by commas. Indices only.
Goal: {g}
{nodes}"""

def parse(c, n):
    out=[]
    for m in re.findall(r"\d+", c):
        v=int(m)
        if 0<=v<n and v not in out: out.append(v)
    return out

def norm(s): return re.sub(r"[^a-z]","",s.lower())

def ollama(goal,nodes,n):
    body=json.dumps({"model":"qwen3:1.7b","stream":False,"think":False,
      "messages":[{"role":"user","content":P.format(g=goal,nodes="\n".join(f"{i} {x}" for i,x in enumerate(nodes)))}],
      "options":{"temperature":0,"num_predict":18}})
    t=time.time()
    o=subprocess.run(["curl","-s","--max-time","40","-X","POST","http://127.0.0.1:11434/api/chat",
      "-H","Content-Type: application/json","-d",body],capture_output=True,text=True).stdout
    ms=(time.time()-t)*1000
    try: return parse(json.loads(o)["message"]["content"],n), ms
    except Exception: return [], ms

def spark(goal,nodes,n):
    body=json.dumps({"model":"Qwen4-35B-A3B","max_tokens":12,"temperature":0,
      "messages":[{"role":"user","content":P.format(g=goal,nodes="\n".join(f"{i} {x}" for i,x in enumerate(nodes)))}],
      "chat_template_kwargs":{"enable_thinking":False}})
    t=time.time()
    o=subprocess.run(["curl","-s","--max-time","40","-X","POST","http://100.105.13.60:8000/v1/chat/completions",
      "-H","Content-Type: application/json","-d",body],capture_output=True,text=True).stdout
    ms=(time.time()-t)*1000
    try: return parse(json.loads(o)["choices"][0]["message"]["content"],n), ms
    except Exception: return [], ms

for name,fn in (("OLLAMA 1.7b",ollama),("SPARK Qwen4",spark)):
    h1=h3=0; ts=[]
    print(f"=== {name} (top-3) ===")
    for goal,nodes,want in CASES:
        r,ms=fn(goal,nodes,len(nodes)); ts.append(ms)
        h1 += r[:1]==[want]; h3 += want in r
        print(f"  rank={r} want={want} {'H1' if r[:1]==[want] else '  '} {'H3' if want in r else 'MISS'} {ms:5.0f}ms")
    print(f"  -> hit@1 {h1}/10, hit@3 {h3}/10, median {sorted(ts)[5]:.0f} ms\n")
