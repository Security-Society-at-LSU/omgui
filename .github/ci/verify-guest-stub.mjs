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
const types = Array.from({length: count}, (_, index) => elf.readUInt32LE(offset + width * index));
if (types.includes(3) || !types.includes(1)) fail();
