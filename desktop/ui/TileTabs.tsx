import {Button} from '@astryxdesign/core/Button';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';

type Choice<T extends string> = {value: T; label: string; short?: string; panelId?: string};

export function TileTabs<T extends string>({label, options, value, onChange, className = '', scroll = false}: {
  label: string; options: readonly Choice<T>[]; value: T; onChange: (next: T) => void; className?: string; scroll?: boolean;
}) {
  return <HStack as="nav" role="tablist" aria-label={label} className={'tile-view-tabs ' + className}
    gap={1} wrap={scroll ? 'nowrap' : 'wrap'} data-scroll={scroll || undefined}
    onKeyDown={event => {
      if (event.altKey || event.ctrlKey || event.metaKey) return;
      const keys = ['ArrowLeft', 'ArrowRight', 'Home', 'End'];
      if (!keys.includes(event.key)) return;
      const tabs = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
      const index = tabs.findIndex(tab => tab === event.target);
      if (index < 0) return;
      event.preventDefault();
      event.stopPropagation();
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1
        : (index + (event.key === 'ArrowLeft' ? -1 : 1) + tabs.length) % tabs.length;
      tabs[next].focus();
      tabs[next].click();
    }}>
    {options.map(option => <Button key={option.value} label={option.label} size="sm" variant="ghost"
      data-omgui-recipe="button.tab" role="tab" aria-selected={value === option.value} aria-controls={option.panelId}
      data-value={option.value} tabIndex={value === option.value ? 0 : -1} onClick={() => onChange(option.value)}>
      {option.short && <>
        <Text type="inherit" color="inherit" className="tile-view-full">{option.label}</Text>
        <Text type="inherit" color="inherit" className="tile-view-short">{option.short}</Text>
      </>}
    </Button>)}
  </HStack>;
}
