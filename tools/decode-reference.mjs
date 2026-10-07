import { readFileSync, readdirSync } from 'node:fs';
import { createHash } from 'node:crypto';

function decodeLog(text, track) {
    const log = text.replace(/\x1b\[[0-9;]*[A-Za-z]/g, '');
    if (!log.includes('Fix Bits level = 0')) throw new Error(`${track}: FCS correction must be disabled`);
    const modem = log.match(/Channel 0: (\d+) baud, AFSK 1200 & 2200 Hz, ([A-Z+-]+), \d+ sample rate(?: \/ (\d+))?/);
    if (!modem) throw new Error(`${track}: missing modem parameters`);
    if (modem[1] !== '1200' || !['A', 'A+', 'B', 'B+'].includes(modem[2]) || !['1', '3'].includes(modem[3] ?? '1')) {
        throw new Error(`${track}: reference requires stock A/B profiles at 1200 baud and decimation 1 or 3`);
    }
    const frames = [];
    let bytes = '';
    let length = null;
    for (const line of log.split('\n')) {
        const header = line.match(/frame .*length = (\d+)$/);
        const row = line.match(/^  ([0-9a-f]{3}):  ((?:[0-9a-f]{2} ){1,16})/);
        if (header) {
            if (length !== null) throw new Error(`${track}: incomplete frame`);
            length = Number(header[1]);
        } else if (row) {
            if (length === null || parseInt(row[1], 16) !== bytes.length / 2) throw new Error(`${track}: malformed dump`);
            bytes += row[2].replaceAll(' ', '');
        } else if (line === '------' && length !== null) {
            if (bytes.length / 2 !== length) throw new Error(`${track}: frame length mismatch`);
            frames.push(bytes);
            bytes = '';
            length = null;
        }
    }
    const decoded = [...log.matchAll(/^DECODED\[/gm)].length;
    if (length !== null || decoded !== frames.length) throw new Error(`${track}: missing hex frames`);
    if (!/\d+ packets decoded/.test(log)) throw new Error(`${track}: incomplete atest run`);
    const source = `stock Dire Wolf atest -h -F 0 -0 -B ${modem[1]} -P ${modem[2]} -D ${modem[3] ?? 1}`;
    return { frames, source };
}

const directory = process.argv[2];
if (!directory) throw new Error('usage: node tools/decode-reference.mjs LOG_DIRECTORY');
const reference = {};
for (let number = 1; number <= 7; number++) {
    const suffix = String(number).padStart(2, '0');
    const track = `wa8lmf${suffix}`;
    const files = readdirSync(directory).filter(name => new RegExp(`^timberwolf-atest${suffix}(?:-[a-z0-9]+)?\\.txt$`).test(name)).sort();
    if (files.length === 0) throw new Error(`${track}: missing reference logs`);
    const logs = files.map(file => decodeLog(readFileSync(`${directory}/${file}`, 'utf8'), track));
    reference[track] = {
        sha256: createHash('sha256').update(readFileSync(`timberwolf/testdata/audio/${track}.wav`)).digest('hex'),
        sources: [...new Set(logs.map(log => log.source))].sort(),
        frames: [...new Set(logs.flatMap(log => log.frames))].sort(),
    };
}
process.stdout.write(`${JSON.stringify(reference, null, 2)}\n`);
