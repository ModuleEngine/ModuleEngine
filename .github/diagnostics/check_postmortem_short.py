"""Fail-closed short collector evidence; never a product-fix verdict."""
from pathlib import Path
import hashlib
import json
import re
import sys

out = Path(sys.argv[1])
errors = []
def require(condition, message):
    if not condition:
        errors.append(message)

status = dict(line.split('=',1) for line in (out/'status.txt').read_text().splitlines()) if (out/'status.txt').is_file() else {}
for mode in ['postmortem','filetrace']:
    for kind in ['boundary','fault']:
        name = kind+'_'+mode
        require(status.get(name)=='0',name+' failed or missing')
        path = out/(kind+'-'+mode+'.log')
        text = path.read_text(errors='replace') if path.exists() else ''
        require('MODULEENGINE_TEST_SKIP' not in text and bool(re.search(r'test result: ok\. 1 passed; 0 failed; 0 ignored;',text)),name+' not exactly one executed/no-skip case')
    path=out/'boundary'/('boundary-'+mode+'.json')
    rows=json.loads(path.read_text()) if path.is_file() else []
    require(len(rows)==10,mode+' missing boundary rows')
    for row in rows:
        delay=row['delay_ms']
        if delay<=80:require(row['outcome']=='accepted',mode+' unexpected positive timeout')
        if delay>=151:require(row['outcome']=='timeout150' and row['pid_after'] is None and row['state_before']==row['state_after'],mode+' lost timeout semantics')
    for name in ['guards','late-guard']:
        path=out/'boundary'/(name+'-'+mode+'.json')
        data=json.loads(path.read_text()) if path.is_file() else {}
        require(data.get('requested_wait_ms')==5,name+' missing wait limit')
        if name=='guards':require(data.get('snapshot',{}).get('status')=='identity_mismatch',mode+' bad identity was accepted')
        else:require(data.get('snapshot') is None,mode+' late model result accepted')
require((out/'boundary-before.sha256').read_text()==(out/'boundary-after.sha256').read_text(),'same worker changed between modes')
records=[]
for path in (out/'trace/postmortem').glob('*.jsonl'):
    for number,line in enumerate(path.read_text().splitlines(),1):
        try:records.append(json.loads(line))
        except ValueError:errors.append('malformed outcome '+path.name+':'+str(number))
for mode in ['postmortem','filetrace']:
    chosen=[r for r in records if r['mode']==mode]
    require(chosen,mode+' has no frozen outcomes')
    timeout=[r for r in chosen if r['exchange_outcome']=='timeout']
    require(timeout,mode+' has no timeout probes')
    for record in chosen:
        require(record['setup']['status']=='ready',mode+' collector setup unavailable')
    for record in timeout:
        probe=record.get('probe') or {}; snapshot=probe.get('snapshot') or {}; fields=snapshot.get('fields') or {}
        require(probe.get('requested_wait_ms')==5 and probe.get('actual_wait_ms',99)<=5,mode+' collection exceeded requested observation window')
        require(snapshot.get('status')=='complete',mode+' missing identity-checked snapshot')
        require(record.get('tick_validation_succeeded') is False,mode+' timeout accepted tick')
        order=[int(record['exchange_finished_ns']),int(probe.get('wait_started_ns',0)),int(probe.get('wait_ended_ns',0)),int(record.get('original_kill_started_ns',0)),int(record.get('original_kill_finished_ns',0))]
        require(order==sorted(order),mode+' outcome/probe/kill order changed')
        require(isinstance(fields.get('state'),str),mode+' missing child state')
        require('syscall_number' in fields and 'wchan' in fields,mode+' missing allowed kernel fields')
        if record.get('fixture_delay_ms')==240:
            require(fields.get('state')=='S' and fields.get('syscall_number') in [35,230] and 'nanosleep' in (fields.get('wchan') or ''),mode+' unexpected240ms control location; investigate instead of long admission')
    require(any(r['schema']=='worker.probe.v1' for r in timeout),mode+' actual fault-latch probe missing')
flushes={}
for path in (out/'trace/postmortem').glob('flush-*.json'):
    receipt=json.loads(path.read_text());flushes[receipt['host']]=receipt
    require(not receipt['issues'] and receipt['failed_originals_retained']==0,'deferred flush failed')
    require(receipt['holds_active_instances'] is False,'deferred storage retained active instance')
    for export in receipt['exports']:
        require(export['verified_byte_equal'] and int(export['copy_started_ns'])>=int(receipt['case_ended_ns']),'bulk export preceded case outcome')
for record in records:
    receipt=flushes.get(record['host'])
    require(receipt is not None,'missing deferred case receipt')
    if receipt:require(int(record['exchange_finished_ns'])<=int(receipt['case_ended_ns']),'outcome occurred after case flush began')
post_pids={r['host'] for r in records if r['mode']=='postmortem'}|{r['child'] for r in records if r['mode']=='postmortem'}
for path in (out/'trace').glob('*.jsonl'):
    for line in path.read_text().splitlines():
        event=json.loads(line)
        require(event['pid'] not in post_pids,'postmortem mode performed phase file IO')
result={'accepted_for_independent_read':not errors,'errors':errors,'outcomes':len(records),'counts':{mode:sum(r['mode']==mode for r in records) for mode in ['postmortem','filetrace']},'limitation':'Collector evidence availability is not timeout causality or product acceptance.149ms is observational; the20ms late-collector model is not historical load.'}
(out/'short-gates.json').write_text(json.dumps(result,indent=2))
print(json.dumps(result))
raise SystemExit(0 if not errors else 1)
