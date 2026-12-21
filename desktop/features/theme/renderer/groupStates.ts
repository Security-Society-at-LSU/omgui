type Condition = readonly [bit: number, selector: string | undefined];

export function groupStates(conditions: readonly Condition[], face: (mask: number) => number) {
  const groups = new Map<number, string[]>();
  const masks = conditions.reduce<number[]>((all, [bit, selector]) =>
    selector ? all.concat(all.map(mask => mask | bit)) : all, [0]);

  function visit(candidates: number[], suffix: string, remaining: readonly Condition[]) {
    for (const [bit, selector] of remaining) {
      if (!selector || candidates.every(mask => face(mask) === face(mask ^ bit))) continue;
      const rest = remaining.filter(([other]) => other !== bit);
      visit(candidates.filter(mask => !(mask & bit)), suffix + `:not(${selector})`, rest);
      visit(candidates.filter(mask => mask & bit), suffix + selector, rest);
      return;
    }
    const index = face(candidates[0]);
    const group = groups.get(index);
    if (group) group.push(suffix);
    else groups.set(index, [suffix]);
  }

  visit(masks, '', conditions);
  return groups;
}
