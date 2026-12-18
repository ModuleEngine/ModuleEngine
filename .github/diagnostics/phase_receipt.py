"""Fail-closed shape/identity classification, never a timeout cause verdict."""
import argparse,collections,json,pathlib
CHILD={10,11,12,20,21,22,23,30,31,40,41,42,43,44,45}
HOST={1,2,3,4,5,6,7,8,49,50,51,60,61,90,91,92}
def classify(d):
 errors=[];groups=[];identities=set()
 if d.get("case_end_ns",0)<=0 or d.get("quiescence_end_ns",0)<d.get("case_end_ns",0):errors.append("missing/invalid case-quiescence bounds")
 if not d.get('workers'):errors.append('no owned worker evidence')
 if d.get('retention_overflow') or d.get('issues') or d.get('quiescence_ok') is not True:errors.append('retention or quiescence failure')
 for w in d.get('workers',[]):
  identity=(w['host'],w['child'],w['nonce'])
  if min(identity)<=0 or identity in identities:errors.append('invalid/duplicate mapping identity')
  identities.add(identity);requests={};clocks={}
  if w['overflow']:errors.append('slot overflow')
  for row in w['rows']:
   if row is None:errors.append('partial publication');continue
   if len(row)!=6 or any(type(x)!=int or x<0 for x in row):errors.append('malformed row');continue
   phase,req,mono,cpu,pid,tid=row
   if min(mono,cpu,pid,tid)<=0:errors.append('zero clock/identity')
   old=clocks.get((pid,tid),(0,0))
   if mono<old[0] or cpu<old[1]:errors.append('reversed per-thread clocks')
   clocks[(pid,tid)]=(mono,cpu)
   if phase in CHILD:
    if pid!=w['child']:errors.append('child identity mismatch')
   elif phase in HOST:
    if pid!=w['host']:errors.append('host identity mismatch')
   else:errors.append('unknown phase')
   if phase not in {90,91,92} and req:requests.setdefault(req,[]).append(row)
  if not requests:errors.append('no request evidence')
  for req,rows in requests.items():
   by={}
   for r in rows:by.setdefault(r[0],[]).append(r)
   if any(len(v)>1 for k,v in by.items() if k not in {6,7}):errors.append('duplicate phase')
   terminal=[r for r in rows if r[0] in {4,5}]
   if len(by.get(1,[]))!=1 or len(terminal)!=1:errors.append('missing/duplicate begin/outcome')
   child=[r for r in rows if r[0] in CHILD]
   if not child:errors.append('no child evidence')
   success=bool(terminal and terminal[0][0]==4)
   kinds=[k for k in (49,50,51) if k in by]
   if len(kinds)!=1 or (success and kinds!=[49]) or (not success and kinds==[49]):errors.append('missing or conflicting typed outcome')
   if success and bool(by.get(22))!=bool(by.get(23)):errors.append("unpaired accepted marker read")
   if 21 in by and 20 not in by:errors.append("marker write end without begin")
   if 23 in by and 22 not in by:errors.append("marker read end without begin")
   required={1,2,8,10,11,12,20,21,30,31,40,41,42,43,44,45,3,4} if success else {1,2,5}
   if not required<=by.keys():errors.append('missing required phase')
   for phases in [[1,10],[40,3,4],[40,41],[1,2,8],[10,11,20,21,30,31,12,44,45,42,43,40,41],[22,23],[1,4],[1,5],[6,7]]:
    present=[by[k][0][2] for k in phases if k in by]
    if present!=sorted(present):errors.append('phase order violation')
   # Timeout prefix can end anywhere, but never claim its missing suffix was completed.
   if not success:
    sequence=[10,11,20,21,30,31,12,44,45,42,43,40,41]
    seen=[k for k in sequence if k in by]
    if seen and seen!=sequence[:len(seen)]:errors.append('non-prefix timeout child phases')
   enter=by.get(30,[]);exit=by.get(31,[])
   groups.append(dict(outcome='accepted' if success else ('timeout' if 50 in by else 'transport_or_packet_error'),child=w['child'],request=req,classification='accepted' if success else 'timeout_or_error_prefix',sleep_started=len(enter),sleep_completed=len(exit),sleep_wall_ns=exit[0][2]-enter[0][2] if len(enter)==len(exit)==1 else None))
 return dict(errors=errors,groups=groups,evidence_complete=not errors,note='Shape only; timeout prefix is incomplete execution, never proof of sleep duration or scheduler cause.')
if __name__=='__main__':
 p=argparse.ArgumentParser();p.add_argument('input',type=pathlib.Path);a=p.parse_args();r=classify(json.loads(a.input.read_text()));print(json.dumps(r,indent=2));raise SystemExit(bool(r['errors']))
