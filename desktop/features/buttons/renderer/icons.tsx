import {Icon, type IconName, type IconType} from '@astryxdesign/core';
import {
  ArrowLeft, Bot, Brain, ChevronUp, Circle, CircleDashed, CircleDot, CircleSlash, Cpu, Eye, FileCode, FileText, Files, Folder,
  Gauge, GitBranch, GitCommitHorizontal, GitCompare, GitFork, GitPullRequest, Globe, GripVertical, House, Image, Layout,
  LoaderCircle, MessageSquare, MicOff, Monitor, PanelRight, PanelRightClose, Paperclip, Pencil, Pin, Play, Plus, RefreshCw,
  RotateCcw, Shield, SlidersHorizontal, Sparkles, Terminal, Zap,
} from 'lucide-react';

export const buttonIconNames = [
  'arrow-up', 'bot', 'brain', 'check', 'chevron-down', 'chevron-left', 'chevron-right', 'chevron-up', 'circle-dot', 'cpu',
  'external-link', 'file-text', 'files', 'folder', 'gauge', 'git-compare', 'git-fork', 'globe', 'image', 'loader-circle',
  'mic', 'mic-off', 'monitor', 'paperclip', 'panel-right', 'panel-right-close', 'pin', 'plus', 'search', 'shield',
  'sliders-horizontal', 'sparkles', 'square', 'terminal', 'triangle-alert', 'wrench', 'play', 'zap', 'eye', 'grip-vertical',
  'circle-check', 'circle-x', 'circle-slash', 'circle-dashed', 'clock', 'timer', 'refresh-cw', 'rotate-ccw', 'git-branch',
  'git-pull-request', 'git-commit-horizontal', 'circle', 'house', 'arrow-left', 'ellipsis', 'file-code', 'pencil', 'chat',
  'panels', 'layout',
] as const;

export type ButtonIconName = (typeof buttonIconNames)[number];

const ASTRYX_ICONS: Readonly<Record<string, IconName>> = {
  'arrow-up': 'arrowUp', check: 'check', 'chevron-down': 'chevronDown', 'chevron-left': 'chevronLeft',
  'chevron-right': 'chevronRight', 'circle-check': 'success', 'circle-x': 'error', clock: 'clock', timer: 'clock',
  ellipsis: 'moreHorizontal', 'external-link': 'externalLink', layout: 'viewColumns', mic: 'microphone',
  panels: 'viewColumns', search: 'search', square: 'stop', 'triangle-alert': 'warning', wrench: 'wrench',
};

const GLYPHS: Readonly<Record<string, IconType>> = {
  'arrow-left': ArrowLeft, bot: Bot, brain: Brain, 'chevron-up': ChevronUp, circle: Circle, 'circle-dashed': CircleDashed,
  'circle-dot': CircleDot, 'circle-slash': CircleSlash, cpu: Cpu, eye: Eye, 'file-code': FileCode, 'file-text': FileText,
  files: Files, folder: Folder, gauge: Gauge, 'git-branch': GitBranch, 'git-commit-horizontal': GitCommitHorizontal,
  'git-compare': GitCompare, 'git-fork': GitFork, 'git-pull-request': GitPullRequest, globe: Globe,
  'grip-vertical': GripVertical, house: House, image: Image, 'loader-circle': LoaderCircle, chat: MessageSquare,
  'mic-off': MicOff, monitor: Monitor, 'panel-right': PanelRight, 'panel-right-close': PanelRightClose, paperclip: Paperclip,
  pencil: Pencil, pin: Pin, play: Play, plus: Plus, 'refresh-cw': RefreshCw, 'rotate-ccw': RotateCcw, shield: Shield,
  'sliders-horizontal': SlidersHorizontal, sparkles: Sparkles, terminal: Terminal, zap: Zap,
};

export function ButtonIcon({name, size = 'sm'}: {name: string | null; size?: 'xsm' | 'sm' | 'md'}) {
  if (!name) return null;
  const astryx = ASTRYX_ICONS[name];
  if (astryx) return <Icon icon={astryx} size={size} aria-hidden />;
  const glyph = Object.hasOwn(GLYPHS, name) ? GLYPHS[name] : undefined;
  return glyph ? <Icon icon={glyph} size={size} aria-hidden /> : null;
}

export function hasButtonIcon(name: string | null): name is ButtonIconName {
  return name !== null && (Object.hasOwn(ASTRYX_ICONS, name) || Object.hasOwn(GLYPHS, name));
}

