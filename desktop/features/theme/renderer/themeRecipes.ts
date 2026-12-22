import {groupStates} from './groupStates';
import type {ThemeSnapshot} from '../shared/api';

const select = ':is(:checked, [aria-selected="true"], [aria-pressed="true"], [data-checked="checked"], [data-selected="selected"])';
const disable = ':is(:disabled, [aria-disabled="true"], [disabled], [data-disabled="disabled"], :not(.tile-tab-group):has(> :is(input, textarea, button):disabled))';
const button = ':focus-visible';
const entry = ':focus-within';
const rowSelected = `:is(${select}, .session-entry[data-active="true"])`;
const normalButton = '.astryx-button:not(.new-session, .session-row, [data-omgui-recipe])';
const scrollable = '.chat-layout, .tile-tabs, .sidebar-list, .terminal-output, .preferences-fields textarea, .astryx-stack';

interface RecipeTarget {
  selector?: string;
  focus?: string;
  selection?: string;
  scrollbar?: 'thumb' | 'track';
  tint?: number;
  cut?: boolean;
}

const targets: Record<string, RecipeTarget> = {
  'button.primary': {selector: `${normalButton}[data-variant="primary"]`},
  'button.accent': {},
  'button.new_session': {selector: '.new-session', cut: true},
  'button.danger': {selector: `${normalButton}[data-variant="destructive"]`},
  'button.secondary': {selector: `${normalButton}[data-variant="secondary"]`},
  'button.ghost': {selector: `${normalButton}[data-variant="ghost"]:not(.transcript-activity-trigger), .tile-icon, .astryx-selector.session-control-trigger`,
    focus: `:is(${button}, .session-control-trigger:has(> :focus-visible, > [aria-expanded="true"]))`},
  'button.row': {selector: '.session-entry, .astryx-selector-option-row, .astryx-dropdown-menu-item',
    focus: `:is(${button}, .session-entry:has(> .session-row:focus-visible))`, selection: rowSelected},
  'button.activity': {},
  'button.tab': {selector: '.astryx-segmented-control-item'},
  'button.flat': {selector: '.transcript-activity-trigger'},
  'tile.tab': {selector: '.tile-tab-group', focus: `:is(${button}, :has(> .tile-tab:focus-visible))`,
    selection: `:is(${select}, :has(> .tile-tab[aria-selected="true"]))`, cut: true},
  'sidebar.list': {selector: '.sidebar-list'},
  'container.ground': {selector: '.tile-viewport, .detached-tile-body'},
  'container.side': {tint: 44, selector: '.tile-bar, .detached-tile-header, .session-sidebar'},
  'container.activity': {tint: 44},
  'container.card': {tint: 58, selector: '.astryx-card:not([data-omgui-recipe])'},
  'container.attention': {},
  'container.raised': {tint: 62, selector: '.astryx-chat-message-bubble[data-sender="user"], .user-bubble'},
  'container.composer': {tint: 64, selector: '.astryx-chat-composer > :has(.composer-keyword-field)'},
  'container.warning': {selector: '.astryx-banner[data-status="warning"], .harness-warning'},
  'container.popup': {tint: 82, selector: '.tile-popover, .composer-suggestions-popup, .astryx-dropdown-menu:not(.astryx-popover *), .astryx-popover:not(.astryx-tooltip), .astryx-dialog[data-variant="standard"]'},
  'container.tooltip': {tint: 92, selector: '.astryx-tooltip'},
  'container.well': {tint: 68, selector: '.astryx-code-block, .terminal-output, .project-patch, pre.preferences-code'},
  'container.error': {selector: '.action-error, .transcript-error, .preferences-error, .tile-error, .astryx-banner[data-status="error"]'},
  'container.badge': {selector: '.astryx-badge:not(.updates-count)'},
  'container.scrim': {},
  'input.field': {tint: 65, focus: entry, selector: [
    '.astryx-text-input', '.session-search:focus-within', ':where(.session-sidebar[data-mobile]) .session-search',
    '.preferences-fields :where(label > input:not([type="checkbox"], [type="hidden"]), input[type="search"])',
    '.tools-panel :where(.tools-search, .tools-form > label > input, .tools-inline > input)',
  ].join(', ')},
  'input.bare': {selector: ':is(.astryx-selector-search, [data-astryx-submenu-regions]) .astryx-text-input', focus: entry},
  'editor.field': {tint: 65, selector: '.astryx-text-area-control, textarea:not(.composer-input, .astryx-text-area-control, .astryx-text-area textarea)', focus: entry},
  'editor.bare': {selector: '.composer-keyword-field', focus: entry},
  'pick.field': {tint: 65, selector: '.astryx-selector:not(.session-control-trigger), :is(.preferences-fields, .tools-panel) select', focus: ':is(:focus-within, :has([aria-expanded="true"]))'},
  'check.box': {selector: '.astryx-checkbox-indicator, .preferences-fields input[type="checkbox"]', focus: ':is(:focus-visible, .astryx-checkbox-input:focus-within .astryx-checkbox-indicator)', selection: `:is(${select}, [data-checked="indeterminate"])`},
  'slider.rail': {selector: '.astryx-slider-track'},
  'slider.handle': {selector: '.astryx-slider-thumb', focus: button},
  'scrollbar.scroller': {selector: scrollable, scrollbar: 'thumb'},
  'scrollbar.rail': {selector: scrollable, scrollbar: 'track'},
  'progress.track': {selector: '.astryx-progress-bar:not([data-omgui-meter]) .astryx-progress-bar-track'},
  'progress.fill': {selector: '.astryx-progress-bar:not([data-omgui-meter]) .astryx-progress-bar-fill'},
  'meter.track': {selector: '.astryx-progress-bar[data-omgui-meter] .astryx-progress-bar-track'},
  'meter.fill': {selector: '.astryx-progress-bar[data-omgui-meter] .astryx-progress-bar-fill:not([data-variant="warning"], [data-variant="error"])'},
  'meter.warn': {selector: '.astryx-progress-bar[data-omgui-meter] .astryx-progress-bar-fill[data-variant="warning"]'},
  'meter.danger': {selector: '.astryx-progress-bar[data-omgui-meter] .astryx-progress-bar-fill[data-variant="error"]'},
};

const selectedBit = 1, hoverBit = 2, pressedBit = 4, focusBit = 8, disabledBit = 16;
const cuts = ['cut.top_left', 'cut.top_right', 'cut.bottom_right', 'cut.bottom_left'] as const;
export type Declarations = Record<string, string | undefined>;

export const hex = (value: string | undefined) => typeof value === 'string' && /^#(?:[\da-f]{6}|[\da-f]{8})$/i.test(value) ? value : undefined;
export function number(value: string | undefined, min: number, max: number) {
  if (typeof value !== 'string' || value.length > 32 || !/^-?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(value)) return;
  const n = Number(value);
  if (n >= min && n <= max) return n;
}
export function length(value: string | undefined, min = 0, max = 16384) {
  const n = number(value, min, max);
  return n === undefined ? undefined : `${n}px`;
}

function face(raw: Record<string, string>, part: string, target: RecipeTarget, glass: boolean, solidBg?: string): Declarations {
  const bg = hex(solidBg) ?? hex(raw.bg);
  const fg = hex(raw.fg);
  const border = hex(raw.border);
  const shadow = hex(raw.shadow);
  const radius = length(raw.radius);
  const field = part.endsWith('.field');
  const fill = glass && target.tint && bg ? `color-mix(in srgb, ${bg} ${target.tint}%, transparent)` : bg;
  const result: Declarations = {
    'background-color': field && fill ? `var(--omgui-editor-fill, ${fill})` : fill,
    color: fg,
    '--color-text-primary': fg,
    '--color-icon-primary': fg,
    'border-radius': part === 'container.composer' && radius ? `min(${radius}, var(--spacing-4))` : radius,
    'border-color': part === 'container.popup' ? 'transparent' : border,
    'padding-inline': length(raw.padding_x),
    'padding-block': length(raw.padding_y),
  };
  if (border) {
    result['border-style'] = 'solid';
    result['border-width'] = length(raw.border_width) ?? '1px';
  }
  if (shadow) {
    const x = length(raw.shadow_x, -4096) ?? '0px';
    const y = length(raw.shadow_y, -4096) ?? '0px';
    result['box-shadow'] = `${x} ${y} ${length(raw.shadow_blur) ?? '0px'} ${shadow}`;
  } else if (field) result['box-shadow'] = 'none';
  if (bg && (field || part.endsWith('.bare') || part.startsWith('button.') || part === 'tile.tab')) {
    result['background-image'] = 'none';
  }
  if (part === 'check.box') result['--color-on-accent'] = fg;
  if (part === 'sidebar.list') {
    const color = hex(raw['rail.color']);
    const width = length(raw['rail.width']) ?? '1px';
    if (color && width !== '0px') {
      result['--omgui-rail-color'] = color;
      result['--omgui-rail-width'] = width;
      result['--omgui-rail-gap'] = length(raw['rail.gap']) ?? '0px';
    }
  }
  const corners = target.cut && cuts.map(key => length(raw[key]) ?? '0px');
  if (corners && corners.some(size => size !== '0px')) {
    const [tl, tr, br, bl] = corners.map(size => `min(${size}, 50%)`);
    const fromEnd = (cut: string) => `calc(100% - ${cut})`;
    result['--omgui-cut-shape'] = `polygon(${tl} 0, ${fromEnd(tr)} 0, 100% ${tr}, 100% ${fromEnd(br)}, ${fromEnd(br)} 100%, ${bl} 100%, 0 ${fromEnd(bl)}, 0 ${tl})`;
    result['--omgui-cut-content'] = '""';
    result['--omgui-cut-bg'] = bg ?? 'transparent';
    if (border) {
      result['--omgui-cut-border'] = border;
      result['--omgui-cut-width'] = result['border-width'];
    }
    result['background-color'] = 'transparent';
    result['border-color'] = 'transparent';
    result['border-radius'] = '0px';
    result['background-image'] = 'none';
  }
  return result;
}

function cases(part: string, target: RecipeTarget, states: number[]) {
  const isButton = part.startsWith('button.');
  const focus = target.focus ?? (isButton ? button : undefined);
  if (!focus || states.every(index => index === states[0])) return new Map([[states[0], []]]);
  const selection = target.selection ?? (isButton ? select : undefined);
  return groupStates([
    [disabledBit, disable], [selectedBit, selection], [hoverBit, ':hover'], [pressedBit, ':active'], [focusBit, focus],
  ], mask => states[mask & disabledBit ? mask & (disabledBit | selectedBit) : mask]);
}

export function paintRecipes(recipes: ThemeSnapshot['recipes'], scope: string, {hasGround, glass}: {hasGround: boolean; glass: boolean},
  add: (selector: string, paint: Declarations) => void) {
  for (const [part, target] of Object.entries(targets)) {
    const recipe = recipes[part];
    if (!recipe) continue;
    const selector = `${scope} :is(${target.selector ? `${target.selector}, ` : ''}[data-omgui-recipe="${part}"])`;
    const solidBg = !hasGround && part === 'container.ground' ? recipe.solidBg : undefined;
    const paint = (index: number) => face(recipe.faces[index], part, target, glass, solidBg);
    if (target.scrollbar) {
      const pseudo = `${selector}[data-omgui-scrolling]::-webkit-scrollbar-${target.scrollbar}`;
      for (const [suffix, mask] of [['', 0], [':hover', hoverBit], [':active', hoverBit | pressedBit]] as const) {
        add(pseudo + suffix, paint(recipe.states[mask]));
      }
      continue;
    }
    const selectors = cases(part, target, recipe.states);
    for (const [index, group] of selectors) {
      const declarations = paint(index);
      if (part === 'slider.rail' && declarations.color) {
        add(`${selector} + div`, {'--color-accent': declarations.color});
      }
      add(selectors.size === 1 ? selector : `${selector}:where(${group.join(', ')})`, declarations);
    }
  }
}
