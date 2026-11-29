/**
 * What the composer offers while a turn runs. Only an agent that takes a message into the running turn (Codex's
 * `turn/steer`: `native_steer` in the session summary) gets "Steer now". For the others (Claude Code holds a second
 * user frame until the turn ends, the ACP agents have no steer) a message sent during a turn waits for the turn to
 * end, and the composer says it is queued.
 */
export function composerMode(streaming: boolean, nativeSteer: boolean | undefined): { steer: boolean; placeholder: string; send: string } {
  if (!streaming) return { steer: false, placeholder: "Message the agent", send: "Send" };
  if (nativeSteer) return { steer: true, placeholder: "Queue the next message, or steer now", send: "Queue" };
  return { steer: false, placeholder: "Queue the next message: this agent reads it when the turn ends", send: "Queue" };
}

/** A message's speaker label in the transcript: a steer that waited for the turn to end is "Queued", not "Steer". */
export function userLabel(item: { steer: boolean; queued?: boolean }): "You" | "Steer" | "Queued" {
  if (!item.steer) return "You";
  return item.queued ? "Queued" : "Steer";
}
