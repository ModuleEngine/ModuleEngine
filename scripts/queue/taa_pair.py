"""Alternating offscreen TAA diagnostic using archived exact test executables.

This does not measure Player presentation or establish a frame-rate target.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from bench import judge_metric

BASELINE_ID = 648
BASELINE_SHA = 'dd182adf73bd6aadb558aa6dc99a8e6be0675b1bc94cb5d8fb4fbc0ee53ee87a'
BASELINE_COMMIT = 'd8005a14d9a9eedc293e9ba0bc058d0a25700c87'
ADAPTER = 'NVIDIA GeForce RTX 4080 SUPER'


def read(path):
    return json.loads(path.read_text(encoding='utf-8-sig'))


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write(path, value):
    path.write_text(json.dumps(value, indent=2), encoding='utf-8')


def percentile(values, fraction):
    ordered = sorted(values)
    return ordered[min(len(ordered)-1, int((len(ordered)-1)*fraction+0.999999))]


def sample_metrics(path):
    data = read(path)
    groups = {}
    for section in ('gpu', 'animation'):
        for row in data[section]:
            if row['adapter'] != ADAPTER:
                raise ValueError('This named route requires the recorded physical RTX adapter')
            key = (section, row.get('count', 20), row['path'], row['taa'], row['requested_culling'])
            groups.setdefault(key, []).append(row)
    result = {}
    for key, rows in groups.items():
        result[key] = {}
        for name, values in {
            'cpu_prepare_ms': [r['work']['cpu_prepare_ms'] for r in rows],
            'cpu_record_ms': [r['work']['cpu_record_ms'] for r in rows],
            'gpu_graph_ms': [r['timings']['gpu']['graph_ms'] for r in rows],
            'offscreen_call_ms': [r['offscreen_call_ms'] for r in rows],
        }.items():
            result[key][name + '/p50'] = statistics.median(values)
            result[key][name + '/p95'] = percentile(values, 0.95)
    return result


def main():
    p = argparse.ArgumentParser()
    p.add_argument('output', type=Path)
    p.add_argument('queue_root', type=Path)
    args = p.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    root = Path.cwd()
    original = args.queue_root / 'results' / str(BASELINE_ID)
    report = read(original / 'report.json')
    if report['commit'] != BASELINE_COMMIT or report['status'] != 'passed':
        raise ValueError('Baseline receipt differs from the reviewed successful probe')
    baseline = original / 'artifacts' / 'taa' / 'vulkan-test.exe'
    if sha(baseline) != BASELINE_SHA:
        raise ValueError('Baseline executable differs from archived proof')
    baseline_root = Path(report['snapshot'])
    inputs = ['crates/render-vulkan/src/temporal_probe.rs']
    inputs += [str(p.relative_to(root)).replace('\\', '/') for p in (root / 'assets' / 'gpu').rglob('*') if p.is_file()]
    input_hashes = {}
    for name in sorted(inputs):
        before, after = baseline_root / name, root / name
        if not before.is_file() or sha(before) != sha(after):
            raise ValueError('Paired workload or shader input changed: ' + name)
        input_hashes[name] = sha(after)
    write(args.output / 'inputs.json', input_hashes)
    subprocess.run([sys.executable, '-B', 'scripts/queue/taa_probe.py', str(args.output / 'candidate-build')], check=True)
    candidate = args.output / 'candidate-build' / 'vulkan-test.exe'
    candidate_sha = sha(candidate)
    cases = {'baseline': [], 'candidate': []}
    parity = []
    for pair in range(5):
        folders = {}
        order = ['baseline', 'candidate'] if pair % 2 == 0 else ['candidate', 'baseline']
        for side in order:
            folder = args.output / f'pair-{pair}' / side
            folder.mkdir(parents=True)
            env = os.environ.copy()
            env['ME_TAA_PROBE_OUTPUT'] = str(folder.resolve())
            env['MODULE_ENGINE_RESOURCE_ROOT'] = str(root)
            executable = baseline if side == 'baseline' else candidate
            expected = BASELINE_SHA if side == 'baseline' else candidate_sha
            if sha(executable) != expected:
                raise ValueError('Executable changed during comparison')
            command = [str(executable), '--exact', 'vulkan::temporal::probe::taa_cost_probe', '--ignored', '--nocapture', '--test-threads=1']
            with (folder / 'stdout.log').open('w', encoding='utf-8') as out, (folder / 'stderr.log').open('w', encoding='utf-8') as err:
                subprocess.run(command, cwd=root, env=env, stdout=out, stderr=err, check=True)
            cases[side].append(sample_metrics(folder / 'probe.json'))
            folders[side] = folder
            print(f'TAA diagnostic pair {pair} {side} complete', flush=True)
        base_images = {p.name: sha(p) for p in folders['baseline'].glob('*.png')}
        candidate_images = {p.name: sha(p) for p in folders['candidate'].glob('*.png')}
        differing = sorted(name for name in set(base_images) | set(candidate_images) if base_images.get(name) != candidate_images.get(name))
        parity.append({'pair': pair, 'images': len(base_images), 'different': differing})
        write(args.output / 'image-parity.json', parity)
        if differing:
            raise ValueError(f'Paired images differ: {differing}')
    rows = []
    for key, metrics in cases['baseline'][0].items():
        for name in metrics:
            values = {side: [case[key][name] for case in samples] for side, samples in cases.items()}
            rows.append({'scenario': list(key), 'metric': name, **judge_metric('timing', values['baseline'], values['candidate'], False)})
    write(args.output / 'comparison.json', {'kind': 'offscreen_diagnostic_not_player_acceptance', 'baseline_commit': BASELINE_COMMIT, 'baseline_sha256': BASELINE_SHA, 'candidate_sha256': candidate_sha, 'input_files': len(input_hashes), 'pairs': 5, 'image_parity': parity, 'metrics': rows})
    for name, expected in input_hashes.items():
        if sha(root / name) != expected:
            raise ValueError('Input changed during comparison: ' + name)


if __name__ == '__main__':
    main()
