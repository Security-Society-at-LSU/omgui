import {useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type CSSProperties, type ReactNode, type RefObject} from 'react';
import {Text, VStack} from '@astryxdesign/core';
import {imageColor, imageNumber, imageTokenSource} from './promptDraft';
import {useComposerSuggestions} from './ComposerSuggestions';

const keywordColors = {
  ultrathink: [0, 330],
  chillax: [180, 235, 62, 45],
  orchestrate: [150, 280],
  workflowz: [30, 150],
  jevify: [300, 420],
  jammin: [20, 320],
} as const;
const joins = String.raw`\p{Alphabetic}\p{Number}_`;
const mentionSource = String.raw`(?<!\P{White_Space})(@(?:"[^"\n]*"|(?!")[^\p{White_Space}]+))`;
const highlightPattern = new RegExp(
  String.raw`(?<![${joins}./\\-])(?<!::)(?:${Object.keys(keywordColors).join('|')})(?![${joins}/\\(-]|\.[${joins}-])|${imageTokenSource}|${mentionSource}`, 'gu',
);
const commandPattern = /^\/[\p{Alphabetic}\p{Number}_.:-]+/u;

function highlight(text: string) {
  let commandEnd: number | undefined;
  let parts: ReactNode[] | undefined;
  let plainStart = 0;
  for (const match of text.matchAll(highlightPattern)) {
    const start = match.index!;
    const [token, digits, mention] = match;
    let mark: ReactNode;
    if (digits !== undefined) {
      const number = imageNumber(digits);
      if (number === undefined) continue;
      mark = <mark key={start} className="composer-image-token" data-image-color={imageColor(number)} data-image-number={number}>
        {token}
      </mark>;
    } else if (mention !== undefined) {
      mark = <mark key={start} className="composer-mention">{mention}</mark>;
    } else {
      commandEnd ??= commandPattern.exec(text)?.[0].length ?? 0;
      if (start < commandEnd) continue;
      const [hue, hueEnd, light = 62, lightEnd = 62] = keywordColors[token as keyof typeof keywordColors];
      const palette = {
        '--composer-ink-hue': hue,
        '--composer-ink-hue-range': hueEnd - hue,
        '--composer-ink-light': light,
        '--composer-ink-light-range': lightEnd - light,
      } as CSSProperties;
      mark = <mark key={start} className="composer-keyword" data-keyword={token} style={palette}>
        {Array.from(token, (letter, i) => <b key={i} style={{'--composer-ink-offset': i / token.length} as CSSProperties}>{letter}</b>)}
      </mark>;
    }
    (parts ??= []).push(text.slice(plainStart, start), mark);
    plainStart = start + token.length;
  }
  if (!parts) return null;
  parts.push(text.slice(plainStart));
  if (text.endsWith('\n')) parts.push('\u200b');
  return parts;
}

function syncScroll(input: HTMLTextAreaElement, mirror: HTMLParagraphElement | null) {
  if (!mirror) return;
  mirror.scrollTop = input.scrollTop;
  mirror.scrollLeft = input.scrollLeft;
}

type ComposerTextareaProps = Omit<ComponentProps<'textarea'>, 'ref' | 'value' | 'onCompositionStart' | 'onCompositionEnd' | 'onBlur' | 'onScroll'> & {
  ref: RefObject<HTMLTextAreaElement | null>;
  value: string;
  suggestionOptions: Parameters<typeof useComposerSuggestions>[0];
  onCompositionChange: (composing: boolean, completed?: HTMLTextAreaElement) => void;
};

export function ComposerTextarea({ref, value, suggestionOptions, onKeyDown, onCompositionChange, ...props}: ComposerTextareaProps) {
  const suggestions = useComposerSuggestions(suggestionOptions);
  const mirrorRef = useRef<HTMLParagraphElement>(null);
  const [composing, setComposing] = useState(false);
  const parts = useMemo(() => composing ? null : highlight(value.replace(/\r\n?/g, '\n')), [composing, value]);
  const hasHighlights = parts !== null;

  function changeComposition(active: boolean, completed?: HTMLTextAreaElement) {
    setComposing(active);
    onCompositionChange(active, completed);
  }

  useLayoutEffect(() => {
    const input = ref.current;
    const mirror = mirrorRef.current;
    if (!input || !mirror) return;
    const parent = mirror.parentElement!;
    const resize = new ResizeObserver(() => {
      const top = input.offsetTop + input.clientTop;
      const left = input.offsetLeft + input.clientLeft;
      const right = parent.clientWidth - left - input.clientWidth;
      const bottom = parent.clientHeight - top - input.clientHeight;
      const {scrollTop, scrollLeft} = input;
      mirror.style.inset = `${top}px ${right}px ${bottom}px ${left}px`;
      mirror.scrollTop = scrollTop;
      mirror.scrollLeft = scrollLeft;
    });
    resize.observe(input);
    return () => resize.disconnect();
  }, [hasHighlights, ref]);

  const field = <VStack gap={0} className="composer-keyword-field" data-highlights={hasHighlights || undefined}>
    {parts && <Text as="p" type="inherit" display="block" ref={mirrorRef}
      className="composer-keyword-mirror" aria-hidden="true" inert>{parts}</Text>}
    <textarea {...props} ref={ref} value={value}
      onScroll={event => syncScroll(event.currentTarget, mirrorRef.current)}
      onCompositionStart={() => changeComposition(true)}
      onCompositionEnd={event => changeComposition(false, event.currentTarget)}
      onBlur={() => changeComposition(false)}
      aria-autocomplete={suggestions.controls ? 'list' : undefined}
      aria-controls={suggestions.controls}
      aria-activedescendant={suggestions.activeDescendant}
      onKeyDown={event => {
        if (!suggestions.onKeyDown(event)) onKeyDown?.(event);
      }} />
  </VStack>;

  return <section className="composer-suggestion-anchor">
    {suggestions.listbox}
    {field}
  </section>;
}
