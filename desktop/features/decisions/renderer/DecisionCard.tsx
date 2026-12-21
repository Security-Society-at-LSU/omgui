// Copyright (c) Meta Platforms, Inc. and affiliates.

import {useSlots} from './slots';

import {useId, useMemo, useRef, useState, type KeyboardEvent} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {CheckboxList, CheckboxListItem} from '@astryxdesign/core/CheckboxList';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {RadioList, RadioListItem} from '@astryxdesign/core/RadioList';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {DecisionCardsProps} from './api';
import type {PendingDecision} from '../../../app/shared/api';
import {isRecord} from '../../../app/shared/validation';

type ControlsProps = {
  decision: PendingDecision;
  disabled: boolean;
  submit: (values: string[], reason?: string) => void;
};
type Option = {label: string; value: unknown};

function DecisionError({children}: {children: string}) {
  return <Text role="alert" as="p" display="block" style={{color: 'var(--color-text-error)'}}>{children}</Text>;
}

const declineValues = ['deny', 'no', 'reject'];

function rememberNote(scope: string | null): string | undefined {
  if (!scope) return undefined;
  if (['file', 'target', 'tool'].includes(scope)) return `Allow for this session remembers this ${scope}.`;
  const folder = scope.startsWith('directory: ') ? scope.slice('directory: '.length).trim() : '';
  return folder ? `Allow for this session remembers the folder ${folder}.` : undefined;
}

function plainKey(event: KeyboardEvent<HTMLElement>) {
  return !event.defaultPrevented && !event.repeat && !event.altKey && !event.ctrlKey && !event.metaKey &&
    !event.shiftKey && !event.nativeEvent.isComposing && event.nativeEvent.keyCode !== 229;
}

function ChoiceInputs({label, description, options, multi, required, disabled, value, onChange, onConfirm}: {
  label: string;
  description?: string;
  options: Option[];
  multi: boolean;
  required: boolean;
  disabled: boolean;
  value: string[];
  onChange: (values: string[]) => void;
  onConfirm?: () => void;
}) {
  const props = {label, isRequired: required, isOptional: !required, isDisabled: disabled};
  const Item = multi ? CheckboxListItem : RadioListItem;
  const items = options.map((option, index) => <Item key={index} label={option.label} value={String(index)} />);
  if (multi) return <CheckboxList {...props} description={description} value={value} onChange={onChange}>
    {items}
  </CheckboxList>;

  const last = Math.min(options.length, 9);
  const hint = onConfirm && last > 0
    ? `With a choice focused, press ${last === 1 ? '1' : `1–${last}`} to select, then Enter to submit.`
    : undefined;
  return <RadioList {...props} description={description && hint ? `${description} ${hint}` : description || hint}
    value={value[0] ?? ''} onChange={choice => onChange(choice === '' ? [] : [choice])}
    onKeyDown={onConfirm && (event => {
      if (disabled || !plainKey(event)) return;
      const target = event.target as HTMLInputElement;
      if (!target.matches('input[type="radio"]') || target !== target.ownerDocument.activeElement) return;
      if (event.key === 'Enter' && target.checked && target.value !== '') {
        event.preventDefault();
        onConfirm();
      } else if (/^[1-9]$/.test(event.key)) {
        const radio = event.currentTarget.querySelector<HTMLInputElement>(`input[type="radio"][value="${Number(event.key) - 1}"]`);
        if (!radio) return;
        event.preventDefault();
        radio.focus();
        radio.click();
      }
    })}>
    {!required && <RadioListItem label="No selection" value="" />}
    {items}
  </RadioList>;
}

function AnswerControls({decision, disabled, submit, cancel}: ControlsProps & {cancel?: () => void}) {
  const question = decision.kind === 'question';
  const plan = decision.kind === 'plan';
  const [draft, setDraft] = useState(question ? '' : decision.body);
  const [selected, setSelected] = useState<string[]>([]);
  const choices = question && decision.options.length > 0;
  const [label, send, dismiss] = choices ? ['Or write your own answer', 'Send written answer', 'Skip question']
    : question ? ['Your answer', 'Send answer', 'Skip question']
    : plan ? ['Revised plan', 'Approve revised plan', 'Cancel edits']
    : ['Text to send', 'Send text', 'Cancel editor'];
  return <VStack gap={3}>
    {choices && <VStack gap={2} hAlign="start">
      <ChoiceInputs label={decision.multi ? 'Choose one or more answers' : 'Choose an answer'}
        options={decision.options} multi={decision.multi} required disabled={disabled} value={selected} onChange={setSelected} />
      <Button label="Send selection" variant="primary" isDisabled={disabled || !selected.length}
        onClick={() => submit(decision.options.filter((_, index) => selected.includes(String(index))).map(option => option.value))} />
    </VStack>}
    <TextArea label={label} value={draft} onChange={setDraft} rows={question ? undefined : 8} isDisabled={disabled} />
    <HStack gap={2} wrap="wrap">
      <Button label={send} variant={choices ? 'secondary' : 'primary'} isDisabled={disabled || (decision.kind !== 'editor' && !draft.trim())}
        onClick={() => plan ? submit(['edit'], draft) : submit([draft])} />
      <Button label={dismiss} variant="ghost"
        isDisabled={disabled} onClick={cancel ?? (() => submit([]))} />
    </HStack>
  </VStack>;
}

function focusNumberedChoice(event: KeyboardEvent<HTMLElement>, scope: ParentNode | null = event.currentTarget) {
  if (!scope || !plainKey(event) || !/^[1-9]$/.test(event.key)) return;
  const button = scope.querySelector<HTMLButtonElement>(
    `[data-approval-choices] button[aria-keyshortcuts="${event.key}"]:enabled`);
  if (!button) return;
  event.preventDefault();
  button.focus();
}

function ReviewControls({decision, disabled, submit}: ControlsProps) {
  const [reason, setReason] = useState('');
  const [editing, setEditing] = useState(false);
  const plan = decision.kind === 'plan';
  if (decision.options.length === 0) return <DecisionError>No response choices are available for this request.</DecisionError>;
  if (editing) return <AnswerControls decision={decision} disabled={disabled} submit={submit} cancel={() => setEditing(false)} />;
  const numbered = decision.kind === 'approval';
  return <VStack gap={3}>
    {decision.options.some(option => declineValues.includes(option.value)) &&
      <TextArea label={plan ? 'Reason for rejecting' : 'Reason for denying'} isOptional rows={2}
        value={reason} onChange={setReason} isDisabled={disabled} />}
    <HStack gap={2} wrap="wrap" role={numbered ? 'group' : undefined} aria-label={numbered ? 'Approval choices' : undefined}
      data-approval-choices={numbered || undefined} onKeyDown={numbered ? focusNumberedChoice : undefined}>
      {decision.options.map(({value, label}, index) => {
        const shortcut = numbered && index < 9 ? String(index + 1) : undefined;
        return <Button key={value} label={label} variant="secondary" isDisabled={disabled}
          aria-label={shortcut ? label : undefined} aria-keyshortcuts={shortcut}
          icon={shortcut && <kbd aria-hidden="true">{shortcut}</kbd>}
          onClick={() => {
            if (plan && value === 'edit') setEditing(true);
            else submit([value], declineValues.includes(value) ? reason : '');
          }} />;
      })}
    </HStack>
  </VStack>;
}

type FieldValue = boolean | string | string[];
type Field = {name: string; label: string; description?: string; required: boolean} & (
  | {kind: 'choice' | 'choices'; options: Option[]; initial: string[]}
  | {kind: 'string' | 'number' | 'integer'; initial: string}
  | {kind: 'boolean'; initial: boolean}
);

function choiceEntries(prop: unknown): Option[] | undefined {
  if (!isRecord(prop)) return;
  const label = (value: unknown) => typeof value === 'string' ? value : JSON.stringify(value) ?? '';
  if (Array.isArray(prop.enum)) return prop.enum.map(value => ({value, label: label(value)}));
  const variants = prop.oneOf ?? prop.anyOf;
  if (Array.isArray(variants) && variants.length > 0 && variants.every(item => isRecord(item) && Object.hasOwn(item, 'const'))) {
    return variants.map(({const: value, title}) => ({value, label: typeof title === 'string' ? title : label(value)}));
  }
}

function parseFields(source: string | null): Field[] {
  const schema: unknown = source === null ? null : JSON.parse(source);
  if (!isRecord(schema) || !isRecord(schema.properties)) throw new Error('The request did not provide a valid form schema.');
  const required = Array.isArray(schema.required) ? new Set(schema.required) : undefined;
  return Object.entries(schema.properties).map(([name, prop]): Field => {
    if (!isRecord(prop)) throw new Error(`The field “${name}” has an invalid definition.`);
    const field = {
      name,
      label: typeof prop.title === 'string' ? prop.title : name,
      description: typeof prop.description === 'string' ? prop.description : undefined,
      required: required?.has(name) ?? false,
    };
    const declaredType = Array.isArray(prop.type) ? prop.type.filter(type => type !== 'null') : [prop.type ?? 'string'];
    const [type] = declaredType;
    const ownChoices = choiceEntries(prop);
    const multi = !ownChoices && type === 'array';
    const choices = ownChoices ?? (multi ? choiceEntries(prop.items) : undefined);
    if (choices) {
      const defaults = new Set((multi && Array.isArray(prop.default) ? prop.default : [prop.default]).map(value => JSON.stringify(value)));
      return {
        ...field,
        kind: multi ? 'choices' : 'choice',
        options: choices,
        initial: choices.flatMap(({value}, index) => defaults.has(JSON.stringify(value)) ? [String(index)] : []),
      };
    }
    if (declaredType.length === 1) {
      if (type === 'boolean') return {...field, kind: type, initial: prop.default === true};
      if (type === 'string' || type === 'number' || type === 'integer') {
        return {...field, kind: type, initial: prop.default == null ? '' : String(prop.default)};
      }
    }
    throw new Error(`The field “${field.label}” uses an unsupported type.`);
  });
}

function fieldAnswer(field: Field, value: FieldValue): unknown {
  if (typeof value === 'boolean') return value;
  if (typeof value === 'string' && value.trim()) {
    if (field.kind !== 'integer' && field.kind !== 'number') return value;
    const raw = value.trim();
    const number = Number(raw);
    const valid = field.kind === 'integer'
      ? /^[+-]?\d+$/.test(raw) && Number.isSafeInteger(number)
      : /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(raw) && Number.isFinite(number);
    if (!valid) throw new Error(`“${field.label}” needs ${field.kind === 'integer' ? 'a whole number in the supported range' : 'a number'}.`);
    return number;
  }
  if (Array.isArray(value) && value.length && 'options' in field) {
    if (field.kind === 'choices') return value.map(index => field.options[Number(index)]?.value);
    const answer = field.options[Number(value[0])]?.value;
    if (answer !== undefined) return answer;
  }
  if (field.required) throw new Error(`“${field.label}” is required.`);
  return undefined;
}

function errorText(error: unknown) {
  return (error instanceof Error ? error.message : String(error)) || 'Unknown error.';
}

function FormControls({decision, disabled, submit}: ControlsProps) {
  const {fields, keyboardChoice, error} = useMemo(() => {
    try {
      const fields = parseFields(decision.fields);
      const required = fields.filter(field => field.required);
      return {fields, keyboardChoice: required.length === 1 && required[0]?.kind === 'choice' ? required[0] : undefined};
    } catch (error) {
      return {error: errorText(error)};
    }
  }, [decision.fields]);
  const [edits, setEdits] = useState(() => new Map<string, FieldValue>());
  const [validation, setValidation] = useState('');
  const read = (field: Field) => edits.get(field.name) ?? field.initial;
  function sendForm() {
    if (!fields) return;
    try {
      const answers = fields.map(field => [field.name, fieldAnswer(field, read(field))] as const);
      setValidation('');
      submit([JSON.stringify(Object.fromEntries(answers))]);
    } catch (error) {
      setValidation(errorText(error));
    }
  }
  return <VStack gap={3}>
    {fields?.map(field => {
      const {name, label, description, required} = field;
      const value = read(field);
      function onChange(next: FieldValue) {
        setEdits(current => new Map(current).set(name, next));
        setValidation('');
      }
      const props = {label, description, isDisabled: disabled, onChange};
      if (Array.isArray(value) && 'options' in field) {
        return <ChoiceInputs key={name} {...field} multi={field.kind === 'choices'} disabled={disabled}
          value={value} onChange={onChange} onConfirm={field === keyboardChoice ? sendForm : undefined} />;
      }
      if (typeof value === 'boolean') return <CheckboxInput key={name} {...props} value={value} />;
      const text = {...props, isRequired: required, value: String(value)};
      return field.kind === 'string' ? <TextArea key={name} {...text} rows={2} /> : <TextInput key={name} {...text} />;
    })}
    {error && <DecisionError>{error}</DecisionError>}
    {validation && <DecisionError>{validation}</DecisionError>}
    <HStack gap={2} wrap="wrap">
      <Button label="Submit form" variant="primary" isDisabled={disabled || !fields} onClick={sendForm} />
      <Button label="Skip form" variant="ghost" isDisabled={disabled} onClick={() => submit([])} />
    </HStack>
  </VStack>;
}

const controlByKind: Record<string, typeof ReviewControls> = {
  approval: ReviewControls,
  question: AnswerControls,
  plan: ReviewControls,
  editor: AnswerControls,
  form: FormControls,
};

function DecisionRequest({decision, onAnswer}: {decision: PendingDecision; onAnswer: DecisionCardsProps['onAnswer']}) {
  const {MessageContent} = useSlots();
  const titleId = useId();
  const dispatched = useRef(false);
  const [status, setStatus] = useState<'ready' | 'sending' | 'sent'>('ready');
  const [error, setError] = useState('');
  async function submit(values: string[], reason = '') {
    if (dispatched.current) return;
    dispatched.current = true;
    setStatus('sending');
    setError('');
    try {
      await onAnswer(decision.id, values, reason);
      setStatus('sent');
    } catch (error) {
      dispatched.current = false;
      setStatus('ready');
      setError(`Could not send your response: ${errorText(error)}`);
    }
  }
  const {kind, body, target, title} = decision;
  const cancelled = decision.status === 'cancelled';
  const note = !cancelled && kind === 'approval' && rememberNote(decision.sessionScope);
  const Controls = Object.hasOwn(controlByKind, kind) ? controlByKind[kind] : undefined;
  return <section aria-labelledby={titleId} data-pending-decision={!cancelled || undefined} tabIndex={-1}>
    <Card data-omgui-recipe={!cancelled && status === 'ready' ? 'container.attention' : undefined}>
      <VStack gap={3}>
        <Heading id={titleId} level={3}>{title.trim() || 'Input requested'}</Heading>
        {target && <HStack gap={2} vAlign="center" wrap="wrap">
          <Text type="label" color="secondary">File</Text>
          <Text type="code" style={{overflowWrap: 'anywhere'}}>{target}</Text>
        </HStack>}
        {body && kind !== 'editor' && (kind === 'approval'
          ? <Text as="p" display="block" type="code" style={{whiteSpace: 'pre-wrap', overflowWrap: 'anywhere'}}>{body}</Text>
          : <MessageContent role={kind === 'plan' ? 'assistant' : 'system'} text={body} />)}
        {note && <Text type="supporting" color="secondary">{note}</Text>}
        {cancelled ? <Text role="status" type="supporting">{decision.reason || 'This request was cancelled.'}</Text> : <>
          {Controls ? <Controls key={kind} decision={decision} disabled={status !== 'ready'} submit={submit} />
            : <DecisionError>This request type is not supported.</DecisionError>}
          {status !== 'ready' && <Text type="supporting" role="status">{status === 'sending' ? 'Sending response…' : 'Response sent.'}</Text>}
          {error && <DecisionError>{error}</DecisionError>}
        </>}
      </VStack>
    </Card>
  </section>;
}

export function DecisionCards({decisions, onAnswer}: DecisionCardsProps) {
  const approvals = decisions.reduce((count, decision) =>
    count + Number(decision.kind === 'approval' && decision.status !== 'cancelled' && decision.options.length > 0), 0);
  const unambiguous = approvals === 1;
  return <>
    {decisions.map(decision => <DecisionRequest key={decision.id} decision={decision} onAnswer={onAnswer} />)}
    {approvals > 0 && <Text as="p" type="supporting" color="secondary" tabIndex={0} className="approval-shortcut-hint"
      onKeyDown={unambiguous ? event => focusNumberedChoice(event, event.currentTarget.parentElement) : undefined}>
      {unambiguous
        ? 'Numbers stay as text while typing. Tab or Shift+Tab to this hint or a choice, press its number, then Enter.'
        : 'Numbers stay as text while typing. Tab to a choice on the approval you want, press its number, then Enter.'}
    </Text>}
  </>;
}
