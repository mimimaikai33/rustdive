import json, subprocess, time
def post(path, body):
    return subprocess.run(["curl","-s","--max-time","90","-X","POST",f"http://127.0.0.1:11434{path}",
      "-H","Content-Type: application/json","-d",json.dumps(body)],capture_output=True,text=True).stdout
post("/api/embed", {"model":"embeddinggemma:300m","input":["warm"]})
# The labels are German because they stand in for real folder names and are fed
# to the embedding model as-is. Their length sets the token count, so renaming
# them would move the ms/text column this script exists to produce.
labels=[f"Ordner {i}" for i in range(30)]
print("n   ms      ms/text")
for n in (1,2,4,8,12,16,24,30):
    texts=["geh in meine buchhaltung"]+labels[:n]
    best=1e9
    for _ in range(3):
        t=time.time(); post("/api/embed", {"model":"embeddinggemma:300m","input":texts}); ms=(time.time()-t)*1000
        best=min(best,ms)
    print(f"{n+1:<3} {best:7.1f}  {best/(n+1):6.1f}")
