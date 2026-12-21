import assert from 'node:assert/strict';
import {test} from 'node:test';
import {groupStates} from './groupStates';

const masks = Array.from({length: 32}, (_, i) => i);
const bits = [16, 1, 2, 4, 8];

test('theme selectors cover each interaction state exactly once, including disabled and unselectable controls', () => {
  for (const selectable of [true, false]) {
    const conditions = bits.map(bit => [bit, selectable || bit !== 1 ? '.state' + bit + '_' : undefined] as const);
    for (const relevant of masks) {
      const face = (m: number) => (m & 16 ? m & 17 : m) & relevant;
      const groups = groupStates(conditions, face);
      for (const mask of masks) {
        const matches: number[] = [];
        for (const [index, selectors] of groups) {
          for (const selector of selectors) {
            if (bits.every(bit => {
              const name = '.state' + bit + '_';
              return !selector.includes(name) || selector.includes(':not(' + name + ')') !== Boolean(mask & bit);
            })) matches.push(index);
          }
        }
        assert.deepEqual(matches, [face(selectable ? mask : mask & ~1)]);
      }
    }
  }
});

test('irrelevant states do not multiply selectors', () => {
  const groups = groupStates([[1, ':checked'], [2, ':hover'], [4, ':active']], mask => mask & 2);
  assert.deepEqual([...groups], [[0, [':not(:hover)']], [2, [':hover']]]);
});

test('only split on focus when the button is pressed', () => {
  const groups = groupStates([[1, ':active'], [2, ':focus']], mask => Number(mask === 3));
  assert.deepEqual(groups.get(1), [':active:focus']);
  assert.deepEqual(groups.get(0), [':not(:active)', ':active:not(:focus)']);
});
