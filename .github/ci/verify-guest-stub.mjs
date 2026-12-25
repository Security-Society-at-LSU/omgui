import {readFileSync} from 'node:fs';

const file = process.argv[2];
const elf = readFileSync(file);
const fail = () => { throw new Error(`${file}: expected a static x86-64 Linux ELF executable`); };
if (elf.length < 64 || elf.subarray(0, 7).toString('hex') !== '7f454c46020101' || ![0, 3].includes(elf[7]) ||
    ![2, 3].includes(elf.readUInt16LE(16)) || elf.readUInt16LE(18) !== 62 || elf.readBigUInt64LE(24) === 0n) fail();
const offset = Number(elf.readBigUInt64LE(32));
const width = elf.readUInt16LE(54);
const count = elf.readUInt16LE(56);
if (offset < 64 || width !== 56 || !count || offset + width * count > elf.length) fail();
const headers = Array.from({length: count}, (_, index) => elf.subarray(offset + width * index, offset + width * (index + 1)));
const loads = headers.filter(header => header.readUInt32LE(0) === 1);
if (!loads.length || headers.some(header => header.readUInt32LE(0) === 3) ||
    loads.some(header => header.readBigUInt64LE(8) + header.readBigUInt64LE(32) > BigInt(elf.length))) fail();
