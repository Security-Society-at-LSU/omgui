import {useLayoutEffect, useRef, type ReactNode} from 'react';
import {VStack} from '@astryxdesign/core/Layout';
import {applyTheme, isolateFonts} from './applyTheme';
import {useLiveTheme} from './liveTheme';
import type {ThemeSnapshot} from '../shared/api';

export function ThemePreview({snapshot, children}: {snapshot?: ThemeSnapshot; children: ReactNode}) {
  const root = useRef<HTMLElement>(null);
  const {snapshot: live} = useLiveTheme();
  useLayoutEffect(() => {
    if (root.current) applyTheme(snapshot ? isolateFonts(snapshot) : null, root.current);
  }, [snapshot, live]);
  useLayoutEffect(() => {
    const element = root.current;
    return () => { if (element) applyTheme(null, element); };
  }, []);
  return <VStack ref={root} className="theme-preview">{children}</VStack>;
}
