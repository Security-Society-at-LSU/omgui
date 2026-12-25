export interface GlowPort {
  useGlowSettings(): {glow: import('../shared/api').ComposerGlowSettings; reduceMotion: boolean | null} | undefined;
}
