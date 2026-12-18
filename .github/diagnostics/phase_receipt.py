"""Classify only owned phase-memory records; missing/overflow is never success."""
import argparse,json,pathlib
p=argparse.ArgumentParser();p.add_argument('input',type=pathlib.Path);a=p.parse_args();d=json.loads(a.input.read_text());errors=[];groups=[]
if not d.get('workers'):errors.append('no owned worker evidence')
if d.get('retention_overflow'):errors.append('retention overflow')
for worker in d['workers']:
 if worker['overflow']:errors.append('slot overflow')
 if any(row is None for row in worker['rows']):errors.append('partial publication')
 requests={}
 for row in worker['rows']:
  if row is None:continue
  phase,req,mono,cpu,pid,tid=row
  if phase in [10,11,12,20,21,22,23,30,31,40,41]:
   if pid!=worker['child']:errors.append('child identity mismatch')
  elif phase in [1,2,3,4,5,6,7,90,91,92]:
   if pid!=worker['host']:errors.append('host identity mismatch')
  else:errors.append('unknown phase')
  if phase not in [90,91,92]:requests.setdefault(req,[]).append(row)
 for req,rows in requests.items():
  if req==0:continue # EOF/error reader notices have no packet identity, never assign to a request.
  if not any(r[0]==1 for r in rows) or not any(r[0] in [4,5] for r in rows):errors.append('missing exchange begin/outcome')
  enter=[r for r in rows if r[0]==30];exit=[r for r in rows if r[0]==31];outcome=[r for r in rows if r[0] in [4,5]]
  groups.append(dict(child=worker['child'],request=req,phases=[r[0] for r in rows],outcome_observed=bool(outcome),sleep_started=len(enter),sleep_completed=len(exit),sleep_wall_ns=exit[0][2]-enter[0][2] if len(enter)==len(exit)==1 else None,note='Missing exit after kill is not proof of sleep duration or scheduler cause.'))
print(json.dumps(dict(errors=errors,groups=groups,evidence_complete=not errors,note='Evidence shape only, not timeout cause or product acceptance.'),indent=2));raise SystemExit(bool(errors))
