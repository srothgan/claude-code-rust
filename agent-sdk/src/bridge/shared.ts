export function asRecordOrNull(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  return value as Record<string, unknown>;
}

export class AsyncQueue<T> implements AsyncIterable<T> {
  private readonly items: { value: T; onDelivery?: () => void }[] = [];
  private readonly waiters: Array<(result: IteratorResult<T>) => void> = [];
  private closed = false;

  enqueue(item: T, onDelivery?: () => void): boolean {
    if (this.closed) {
      return false;
    }
    const waiter = this.waiters.shift();
    if (waiter) {
      onDelivery?.();
      waiter({ value: item, done: false });
      return true;
    }
    this.items.push({ value: item, onDelivery });
    return true;
  }

  discardBuffered(): void {
    this.items.length = 0;
  }

  withdraw(matches: (item: T) => boolean): boolean {
    const index = this.items.findIndex((item) => matches(item.value));
    if (index < 0) return false;
    this.items.splice(index, 1);
    return true;
  }

  close(): void {
    if (this.closed) {
      return;
    }
    this.closed = true;
    while (this.waiters.length > 0) {
      const waiter = this.waiters.shift();
      waiter?.({ value: undefined, done: true });
    }
  }

  [Symbol.asyncIterator](): AsyncIterator<T> {
    return {
      next: async (): Promise<IteratorResult<T>> => {
        const item = this.items.shift();
        if (item) {
          item.onDelivery?.();
          return { value: item.value, done: false };
        }
        if (this.closed) {
          return { value: undefined, done: true };
        }
        return await new Promise<IteratorResult<T>>((resolve) => {
          this.waiters.push(resolve);
        });
      },
    };
  }
}
