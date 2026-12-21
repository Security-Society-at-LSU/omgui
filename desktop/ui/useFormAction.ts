import {useCallback, useRef, useState} from 'react';

export type SaveFeedback = {field?: string; notice?: string; error?: string};

export function useFormAction(describeError: (cause: unknown) => string = String) {
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<SaveFeedback>({});
  const clear = useCallback(() => setFeedback({}), []);

  const reportError = useCallback((cause: unknown) => setFeedback({error: describeError(cause)}), [describeError]);

  async function run(action: () => Promise<string | void>, field?: string) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setFeedback({field});
    try {
      const notice = await action();
      if (notice) setFeedback({field, notice});
    } catch (cause) {
      setFeedback({field, error: describeError(cause)});
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  return {busy, feedback, clear, run, reportError};
}
