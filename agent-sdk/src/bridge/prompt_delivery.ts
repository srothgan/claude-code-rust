/** SDK handoff and interrupt routing for one query. Queue order conveys no ownership. */
export class PromptDelivery {
  private readonly waiting = new Map<string, "delivered" | "queued">();
  private readonly active: string[] = [];
  // Only identities survive a terminal transition. The query owns their lifetime.
  private readonly retired = new Set<string>();
  private readonly results = new Set<string>();
  private conversation?: { id: string; initialSessionId: string };

  get conversationId(): string | undefined {
    return this.conversation?.id;
  }

  get initialSessionId(): string | undefined {
    return this.conversation?.initialSessionId;
  }

  retiredBatch(ids: readonly string[]): boolean {
    return ids.length > 0 && ids.every((id) => this.retired.has(id));
  }

  delivered(id: string): void {
    this.waiting.set(id, "delivered");
  }

  queued(id: string): boolean {
    if (this.waiting.get(id) !== "delivered") return false;
    this.waiting.set(id, "queued");
    return true;
  }

  *queuedIds(): Iterable<string> {
    for (const [id, state] of this.waiting) {
      if (state === "queued") yield id;
    }
  }

  cancelled(id: string): boolean {
    if (!this.waiting.delete(id)) return false;
    this.retired.add(id);
    return true;
  }

  started(id: string): void {
    // The same UUID can be echoed by lifecycle, stream, assistant and result.
    // Only the first observation of a delivered prompt advances the target.
    if (!this.waiting.delete(id)) return;
    this.active.push(id);
  }

  canInterrupt(id: string): boolean {
    if (this.active.length) return this.active.at(-1) === id;
    return this.waiting.get(id) === "delivered";
  }

  /** A delayed result must not close a newer execution. A result can itself
   * supply the first start evidence, including for a whole batch. */
  finish(ids: readonly string[], resultId?: string): boolean {
    if (this.retiredBatch(ids) || (resultId && this.results.has(resultId))) return false;
    const target = this.active.at(-1);
    if (target !== undefined) {
      if (!ids.includes(target)) return false;
    } else if (ids.length && this.waiting.size && !ids.some((id) => this.waiting.has(id))) {
      return false;
    }
    if (resultId) this.results.add(resultId);
    for (const id of ids) {
      this.waiting.delete(id);
      this.retired.add(id);
    }
    this.retireBatch();
    return true;
  }

  private retireBatch(): void {
    for (const id of this.active) this.retired.add(id);
    this.active.length = 0;
  }

  reset(conversation?: { id: string; initialSessionId: string }, trigger?: string): void {
    this.conversation = conversation;
    if (trigger) this.retired.add(trigger);
    this.retireBatch();
    for (const id of this.waiting.keys()) this.retired.add(id);
    this.waiting.clear();
  }
}
