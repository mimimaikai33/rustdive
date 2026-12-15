import json, subprocess, math, re
rows=json.load(open('/tmp/finder_nodes.json'))
def clean(l):
    cur=l.strip()
    for _ in range(3):
        if ", " not in cur: break
        h,t=cur.rsplit(", ",1); t=t.strip()
        # German UI needles: these literals are matched against what the German
        # Finder actually appends to a label ("Fehler", "2 Objekte",
        # "Eintraege", "von 12"). They are data, not prose: translating them
        # would silently stop the cleaning from working.
        st = t=="Fehler" or "Objekt" in t or "Elemente" in t or "Eintr" in t or t.startswith("von ") \
             or (t[:1].isdigit() and ("GB" in t or "MB" in t or "KB" in t))
        if not st or not h.strip(): break
        cur=h.strip()
    return cur
def post(body):
    return json.loads(subprocess.run(["curl","-s","--max-time","90","-X","POST",
      "http://127.0.0.1:11434/api/embed","-H","Content-Type: application/json",
      "-d",json.dumps(body)],capture_output=True,text=True).stdout)["embeddings"]
def cos(a,b):
    d=sum(x*y for x,y in zip(a,b)); na=math.sqrt(sum(x*x for x in a)); nb=math.sqrt(sum(y*y for y in b))
    return d/(na*nb) if na and nb else 0.0

# Measured input. The goals are German because they are the commands that were
# actually spoken, and the expected labels are the real folder names on the
# measured Finder screen. Both feed the embedding call, so neither moves.
GOALS=[("geh in meine buchhaltung","03_Finanzen"),("zeig mir meine projekte","04_Dev_Projekte"),
       ("wo sind meine screenshots","01_Screenshots"),("oeffne den ordner mit den dokumenten","05_Docs_Reports"),
       ("zeig mir den schreibtisch","Schreibtisch"),("alte sachen aufraeumen","07_Alt_Unclassifiziert"),
       ("wo liegt meine festplatte","Macintosh HD"),("zeig mir meine entwicklungsordner","04_Dev_Projekte")]

VARIANTS={
 "plain":       (lambda g: g,                                   lambda r,n: f"{n['role'].replace('AX','')}: {clean(n['label'])}"),
 "search-result":(lambda g: f"task: search result | query: {g}", lambda r,n: f"title: none | text: {n['role'].replace('AX','')}: {clean(n['label'])}"),
 "query-doc":   (lambda g: f"task: search result | query: {g}", lambda r,n: f"task: search result | query: {n['role'].replace('AX','')}: {clean(n['label'])}"),
 "question":    (lambda g: f"task: question answering | query: {g}", lambda r,n: f"title: none | text: {n['role'].replace('AX','')}: {clean(n['label'])}"),
}
texts_by_variant={k:[d(r,n) for r,n in [(rr,rr) for rr in rows]] for k,(q,d) in VARIANTS.items()}
for name,(qp,dp) in VARIANTS.items():
    docs=[dp(r,r) for r in rows]
    E=post({"model":"embeddinggemma:300m","input":docs})
    hit=0
    print(f"=== {name} ===")
    for goal,want in GOALS:
        gv=post({"model":"embeddinggemma:300m","input":[qp(goal)]})[0]
        sims=sorted(((cos(gv,v),i) for i,v in enumerate(E)),reverse=True)
        lab=rows[sims[0][1]]['label']
        ok=want.lower() in lab.lower(); hit+=ok
        print(f"  {'OK ' if ok else 'FAIL'} {sims[0][0]:.3f} {lab[:38]:<40} want {want}")
    print(f"  -> {hit}/{len(GOALS)}\n")
