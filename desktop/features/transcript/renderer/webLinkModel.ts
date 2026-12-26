import {createMarkdownPlugin, createMarkdownTextTransform} from '@astryxdesign/core/Markdown/plugins';
import {surfaceTarget} from '../../surfaces/shared/api';

const plugin = 'transcript-web-links';
const pattern = /<([Hh][Tt][Tt][Pp][Ss]?:\/\/[^\s<>]+)>|[Hh][Tt][Tt][Pp][Ss]?:\/\/[^\s<>]+/g;
const trailing = new Set('?!.,:*_~;"\'');
const continuation = /[A-Za-z0-9/=<]/;

function isWeb(url: string) {
  return surfaceTarget(url)?.kind === 'url';
}

function link(url: string) {
  return {type: 'link', url, children: [{type: 'text', value: url}]} as const;
}

function peeledLength(raw: string): number {
  let open = 0;
  let close = 0;
  for (let index = 0; index < raw.length; index++) {
    const character = raw[index];
    if (character === '(') open++;
    else if (character === ')') close++;
  }
  let end = raw.length;
  while (end > 0) {
    const character = raw[end - 1];
    if (trailing.has(character)) end--;
    else if (character === ')' && close > open) {
      close--;
      end--;
    } else break;
  }
  return end;
}

export const webLinksPlugin = createMarkdownPlugin<typeof plugin>({
  name: plugin,
  apiVersion: 1,
  transform: createMarkdownTextTransform({
    pattern,
    requiredSubstrings: ['://'],
    getEndIndex(text, match) {
      if (match[1] === undefined ? match.index > 0 && continuation.test(text[match.index - 1]) : !isWeb(match[1])) return false;
      return match.index + match[0].length;
    },
    replace(match) {
      if (match[1] !== undefined) return link(match[1]);
      const raw = match[0];
      const end = peeledLength(raw);
      const url = raw.slice(0, end);
      if (!isWeb(url)) return {type: 'text', value: raw};
      const rest = raw.slice(end);
      return rest ? [link(url), {type: 'text', value: rest}] : link(url);
    },
  }),
});
