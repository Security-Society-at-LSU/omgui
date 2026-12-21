import type {BlockNodeWithMath, MarkdownAstBlockContent, MarkdownAstExtensionNode} from '@astryxdesign/core/Markdown/parser';
import {imagePreviewPath} from '../../images/shared/api';
import {previewableReference} from '../../surfaces/shared/api';

export type PreviewItem = {url: string; label: string; image: boolean};

const separator = /^[\s.,·]*$/u;

type Block = MarkdownAstBlockContent<MarkdownAstExtensionNode>;

function previewableImage(url: string): boolean {
  const path = imagePreviewPath(url);
  return path !== 'disallowed' && path !== 'unsupported';
}

function textValue(text: {value: string} | {content: string}) {
  return 'value' in text ? text.value : text.content;
}

function blockPreviews(node: Block | BlockNodeWithMath): PreviewItem[] | undefined {
  if (node.type !== 'image' && node.type !== 'paragraph') return;
  const items: PreviewItem[] = [];
  for (const child of node.type === 'paragraph' ? node.children : [node]) {
    if (child.type === 'break' || (child.type === 'text' && separator.test(textValue(child)))) continue;
    if (child.type !== 'image' && child.type !== 'link') return;
    const url = 'url' in child ? child.url : child.type === 'image' ? child.src : child.href;
    if (!previewableReference(url, previewableImage)) return;
    if (child.type === 'image') {
      items.push({url, label: child.alt, image: true});
    } else {
      const text = child.children[0];
      if (child.children.length !== 1 || text.type !== 'text') return;
      items.push({url, label: textValue(text), image: false});
    }
  }
  return items.length ? items : undefined;
}

export function mayGroupPreviews(text: string): boolean {
  const first = text.indexOf('](');
  return first !== -1 && text.includes('](', first + 2) || text.includes(']:');
}

export function isSettledPreview(node: BlockNodeWithMath): boolean {
  return node.type === 'image' ? previewableReference(node.src, previewableImage) : blockPreviews(node) !== undefined;
}

export function groupPreviews<Node extends Block, Group>(
  nodes: readonly Node[], group: (items: PreviewItem[]) => Group,
): (Node | Group)[] | undefined {
  const out: (Node | Group)[] = [];
  let run: PreviewItem[] | undefined;
  let grouped = false;
  for (let i = 0; i <= nodes.length; i++) {
    const node = nodes[i];
    const found = node && blockPreviews(node);
    if (found) {
      if (run) run.push(...found);
      else run = found;
      continue;
    }
    if (run) {
      if (run.length > 1) {
        out.push(group(run));
        grouped = true;
      } else {
        out.push(nodes[i - 1]);
      }
      run = undefined;
    }
    if (node) out.push(node);
  }
  return grouped ? out : undefined;
}
