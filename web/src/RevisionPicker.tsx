import { useMemo, useRef, useState } from "react";
import { ArrowDownIcon, ArrowUpIcon } from "@radix-ui/react-icons";
import type { ResultThread } from "./resultThreadModel";
import type { RevisionItem } from "./revisionPlan";
import "./revision-picker.css";

type Props = {
  threads: ResultThread[]; items: RevisionItem[]; onChange: (items: RevisionItem[]) => void; disabled: boolean;
};
type Message = ResultThread["messages"][number];
const name = (actor: ResultThread["binding"]["reader"]) =>
  (actor.team_name.trim() || actor.team_id) + " · " + (actor.agent_name.trim() || actor.agent_id);
const time = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
const captions = { question: "提问", followup: "追问", reply: "原作者答复", accept: "读者采纳", close: "结束" };

function labels(threads: ResultThread[]) {
  const sessions = new Map<string, Set<string>>();
  const reads = new Map<string, number>();
  for (const { binding: { reader } } of threads) {
    const who = name(reader);
    const group = sessions.get(who) ?? new Set<string>();
    sessions.set(who, group.add(reader.session_id));
    reads.set(reader.session_id, (reads.get(reader.session_id) ?? 0) + 1);
  }
  return new Map(threads.map(({ id, binding: { reader, reader_turn } }) => {
    const who = name(reader);
    const session = sessions.get(who)!.size > 1 ? " · 会话 " + reader.session_id : "";
    const turn = reads.get(reader.session_id)! > 1 ? " · 读取轮次 " + reader_turn : "";
    return [id, who + session + turn];
  }));
}

export function RevisionPicker(props: Props) {
  if (!props.threads.length) return null;
  const key = JSON.stringify(props.threads.map(({ id, binding, messages }) =>
    [binding.publisher.session_id, binding.result_id, binding.published_turn, id, messages.at(-1)!.id]));
  return <Picker key={key} {...props} />;
}

function Picker({ threads, items, onChange, disabled }: Props) {
  const readers = useMemo(() => labels(threads), [threads]);
  const parked = useRef(new Map<string, string>());
  // Keep unchecked rows in place. Reordering changes only the selected slots.
  const [slots, setSlots] = useState(() => threads.map(thread => thread.id));
  const sources = new Map(threads.map(thread => [thread.id, thread]));
  const indices = new Map(items.map(({ thread }, index) => [thread.id, index]));
  let next = 0;
  const rows = slots.map(id => indices.has(id) ? items[next++].thread : sources.get(id)!);

  function select(checked: boolean, id?: string) {
    const selected: RevisionItem[] = [];
    for (const thread of rows) {
      const index = indices.get(thread.id);
      const item = index === undefined ? undefined : items[index];
      if (id === undefined || id === thread.id) {
        if (checked) selected.push(item ?? { thread, note: parked.current.get(thread.id) ?? "" });
        else if (item) parked.current.set(thread.id, item.note);
      } else if (item) selected.push(item);
    }
    setSlots(rows.map(thread => thread.id));
    onChange(selected);
  }

  function move(index: number, to: number) {
    const reordered = items.slice();
    [reordered[index], reordered[to]] = [reordered[to], reordered[index]];
    onChange(reordered);
  }

  return <div className="rp-picker">
    <div className="rp-bar">
      <span role="status">已选 {items.length}/{threads.length} 条</span>
      <button type="button" disabled={disabled || items.length === threads.length} onClick={() => select(true)}>全选</button>
      <button type="button" disabled={disabled || !items.length} onClick={() => select(false)}>取消全选</button>
    </div>
    <ol aria-label="已采纳的修订意见">{rows.map(thread => {
      const { id, messages, binding: { publisher } } = thread;
      const reader = readers.get(id)!;
      const index = indices.get(id);
      const selected = index !== undefined;
      const last = messages.at(-1)!;
      return <li key={id} data-selected={selected}>
        <div className="rp-head">
          <label>
            <input type="checkbox" checked={selected} aria-label={"选入 " + reader} disabled={disabled}
              onChange={event => select(event.target.checked, id)} />
            {selected && <span className="rp-position">{index + 1}</span>}
            <bdi>{reader}</bdi>
          </label>
          <time dateTime={last.at} title={last.at}>{time.format(new Date(last.at))}</time>
          {selected && items.length > 1 && <div className="rp-order">
            <button type="button" disabled={disabled || index === 0} title="上移" aria-label={"上移 " + reader}
              onClick={() => move(index, index - 1)}><ArrowUpIcon aria-hidden="true" /></button>
            <button type="button" disabled={disabled || index === items.length - 1} title="下移" aria-label={"下移 " + reader}
              onClick={() => move(index, index + 1)}><ArrowDownIcon aria-hidden="true" /></button>
          </div>}
        </div>
        <div className="rp-body">
          <Exchange messages={messages.slice(-3)} />
          <details>
            <summary>来源与前文 · 原作者 <bdi>{name(publisher)}</bdi></summary>
            <Source thread={thread} />
          </details>
          {selected && <textarea disabled={disabled} rows={2} aria-label={"补充要求 " + reader}
            placeholder="补充要求（可选），留空按采纳意见核对" value={items[index].note}
            onChange={event => {
              const note = event.target.value;
              onChange(items.map((item, i) => i === index ? { ...item, note } : item));
            }} />}
        </div>
      </li>;
    })}</ol>
  </div>;
}

function Exchange({ messages }: { messages: Message[] }) {
  return <div className="rp-exchange">{messages.map(message =>
    <div key={message.id} data-kind={message.kind}>
      <span>{captions[message.kind]}</span>
      <p dir="auto">{message.text.trim() ? message.text : "已采纳"}</p>
    </div>
  )}</div>;
}

function Source({ thread }: { thread: ResultThread }) {
  const { id, messages, binding: { result_id, published_turn, reader, publisher, reader_turn } } = thread;
  return <div className="rp-source">
    {messages.length > 3 && <Exchange messages={messages.slice(0, -3)} />}
    <div>原稿 <code>{result_id}</code> · 发布轮次 <code>{published_turn}</code></div>
    <div>原作者会话 <code>{publisher.session_id}</code></div>
    <div>读者会话 <code>{reader.session_id}</code> · 读取轮次 <code>{reader_turn}</code></div>
    <div>协商通道 <code>{id}</code></div>
    {messages.map(message => <div key={message.id}>
      {captions[message.kind]} <code>{message.id}</code> · 轮次 <code>{message.turn_id}</code>
      {message.scientific_workflow && " · 科研工作流"}
    </div>)}
  </div>;
}
