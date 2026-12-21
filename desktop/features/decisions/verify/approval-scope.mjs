import assert from 'node:assert/strict';
import {join} from 'node:path';

const first = 'Orchard permission example';
const second = 'Station permission example';
const fullAccess = 'Full access';
const existingScope = 'Skip approvals for this chat only, starting next message';
const draftScope = 'Skip approvals for this chat only';
const defaultScope = 'Follow the saved OMP setting';

export async function seedApprovalScope(native, data, root) {
  for (const [folder, title] of [['orchard', first], ['station', second]]) {
    const id = await native.startSession(data, 'omp', join(root, folder));
    await native.renameSession(data, id, title);
  }
}

export async function exerciseApprovalScope(contents, {clickButton, evaluate, expectPage, press, screenshot}, relaunch) {
  function permissionIs(value) {
    return expectPage(contents, `Permissions showing ${value} with the menu closed`, ({ready, addMenu: control}, expected) => {
      return ready(control) && control.getAttribute('aria-expanded') === 'false' && control.getAttribute('aria-description') === `Permissions: ${expected}`;
    }, value);
  }

  async function selectSaved(title, value) {
    await clickButton(contents, title, 'nav');
    await expectPage(contents, `the selected saved chat ${title}`, ({button, headingIs, nav}, expected) =>
      headingIs(expected) && button(expected, nav)?.getAttribute('aria-current') === 'true', title);
    await permissionIs(value);
  }

  async function selectDraft(value) {
    await press(contents, 'N', {in: () => document.activeElement, modifiers: ['control']});
    await expectPage(contents, 'the new OMP chat composer', ({composer, harness, ready}) =>
      composer?.closest('[data-new-chat]') && ready(harness) && /^omp$/i.test(harness.innerText.trim()) &&
      ready(composer) && composer.value === '');
    await permissionIs(value);
  }

  const permissions = ({addMenu}) => addMenu;
  const focused = () => document.activeElement;

  async function focusPermissions() {
    const tabStops = await expectPage(contents, 'an enabled Permissions picker', ({ready, addMenu}) =>
      ready(addMenu) && document.querySelectorAll('button, a[href], input, select, textarea, [tabindex]').length + 2);
    for (let steps = 0; steps <= tabStops; steps++) {
      if (await evaluate(contents, ({addMenu}) => document.activeElement === addMenu)) return;
      if (steps === tabStops) break;
      await press(contents, 'Tab', {in: () => document.activeElement});
    }
    assert.fail('Could not reach Permissions with Tab');
  }

  function menuIs(selected, active, disclosures = []) {
    return expectPage(contents, `the keyboard-open Permissions list with ${selected} selected and ${active} active` +
      (disclosures.length ? `, showing all of ${disclosures.map(([, copy]) => JSON.stringify(copy)).join(' and ')}` : ''),
    ({ready, visible}, selected, active, disclosures) => {
      const list = document.querySelector('[role="group"][aria-label="Permissions"]');
      if (!visible(list)) return false;
      const selectedRow = list.querySelector('[role="menuitemradio"][aria-checked="true"]');
      const activeRow = document.activeElement;
      if (!list.contains(activeRow) || !ready(activeRow) ||
          activeRow.getAttribute('aria-checked') !== String(selected === active)) return false;
      const textIn = (row, text) => [...(row?.querySelectorAll('span') ?? [])]
        .find(node => !node.childElementCount && node.textContent === text);
      if (!textIn(selectedRow, selected) || !textIn(activeRow, active)) return false;
      if (!disclosures.length) return true;

      for (let layer = list; layer; layer = layer.parentElement) {
        if (layer.getAnimations().some(animation => animation.playState === 'running' &&
            Number.isFinite(animation.effect?.getComputedTiming().endTime))) return false;
      }
      function fullyVisible(node) {
        if (!visible(node) || !node.checkVisibility({opacityProperty: true})) return false;
        const range = document.createRange();
        range.selectNodeContents(node);
        const lines = [...range.getClientRects()].filter(({width, height}) => width > 0 && height > 0);
        let left = 0, top = 0, right = document.documentElement.clientWidth, bottom = document.documentElement.clientHeight;
        for (let ancestor = node; ancestor; ancestor = ancestor.parentElement) {
          const {display, overflowX, overflowY} = getComputedStyle(ancestor);
          if (display === 'inline' || display === 'contents') continue;
          const clipsX = ancestor === list || overflowX !== 'visible';
          const clipsY = ancestor === list || overflowY !== 'visible';
          if (!clipsX && !clipsY) continue;
          const bounds = ancestor.getBoundingClientRect();
          const x = bounds.left + ancestor.clientLeft;
          const y = bounds.top + ancestor.clientTop;
          if (clipsX) {
            left = Math.max(left, x);
            right = Math.min(right, x + ancestor.clientWidth);
          }
          if (clipsY) {
            top = Math.max(top, y);
            bottom = Math.min(bottom, y + ancestor.clientHeight);
          }
        }
        return lines.length > 0 && lines.every(line => line.left >= left - 1 && line.right <= right + 1 &&
          line.top >= top - 1 && line.bottom <= bottom + 1);
      }
      return disclosures.every(([label, description]) => {
        const row = label === active ? activeRow : selectedRow;
        return fullyVisible(textIn(row, label)) && fullyVisible(textIn(row, description));
      });
    }, selected, active, disclosures);
  }

  async function previewFullAccess(selected, disclosures, variant) {
    await press(contents, 'Down', {in: permissions, until: ({modelSubmenu, ready}) => ready(modelSubmenu('Permissions'))});
    await press(contents, 'End', {in: focused, until: ({modelSubmenu}) => document.activeElement === modelSubmenu('Permissions')});
    await press(contents, 'Right', {in: focused});
    await menuIs(selected, selected);
    await press(contents, 'End', {in: focused});
    await menuIs(selected, fullAccess, disclosures);
    await screenshot(contents, variant);
  }

  async function chooseFullAccess() {
    await press(contents, 'Enter', {in: focused});
    await permissionIs(fullAccess);
  }

  const defaultMode = relaunch ? 'Auto-edit' : 'Ask first';
  await selectSaved(first, relaunch ? fullAccess : defaultMode);
  if (!relaunch) {
    await focusPermissions();
    await press(contents, 'F', {in: permissions});
    await permissionIs(defaultMode);
    await previewFullAccess(defaultMode, [[fullAccess, existingScope]], 'before-full');
    await chooseFullAccess();
  }
  await selectSaved(second, defaultMode);

  await selectDraft(defaultMode);
  const inherited = `Harness default (${defaultMode})`;
  await focusPermissions();
  await previewFullAccess(inherited, [[inherited, defaultScope], [fullAccess, draftScope]], relaunch ? 'relaunch' : 'draft');
  if (relaunch) {
    await press(contents, 'Left', {in: focused});
    await press(contents, 'Escape', {in: focused});
    await permissionIs(defaultMode);
    return;
  }

  await chooseFullAccess();
  await selectSaved(first, fullAccess);
  await selectSaved(second, defaultMode);
  await selectDraft(fullAccess);
}
