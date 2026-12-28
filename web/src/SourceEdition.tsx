import { useId, useLayoutEffect, useRef, useState } from "react";
import { ChevronRightIcon, LayersIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText } from "./api";
import { useEditions } from "./EditionScope";
import { editionAuthor, readEditions, type Editions } from "./editionModel";
import { metadata, nonempty } from "./resultDocument";
import type { ResultSource } from "./types";
import "./source-edition.css";

type Props = { token: string; workspace: string; source: ResultSource; disabled?: boolean };
type List = Extract<Editions, { mode: "list" }>;
type State = { loading: true } | { error: string } | { list: List };

export function SourceEdition(props: Props) {
  const { token, workspace, source } = props;
  if (!nonempty(token) || !nonempty(workspace) || !metadata(source) ||
      !source.result_id.startsWith(source.team_id + ".") || !/^[\w.:-]+$/.test(source.result_id.slice(source.team_id.length + 1))) return null;
  return <Panel key={JSON.stringify([token, workspace, source])} {...props} />;
}

function Panel({ token, workspace, source, disabled }: Props) {
  const id = useId();
  const [state, setState] = useState<State>();
  const active = useRef<AbortController | null>(null);
  const author = editionAuthor({ workspace, team_id: source.team_id, agent_id: source.agent_id, session_id: source.session_id });

  function cancel() {
    const request = active.current;
    active.current = null;
    request?.abort();
  }
  useLayoutEffect(() => cancel, []);
  useLayoutEffect(() => {
    if (disabled && active.current) {
      cancel();
      setState(undefined);
    }
  }, [disabled]);

  // The catalog has counts only. The dialog revalidates the exact
  // publication before reading any discussion or revision details.
  async function read() {
    if (active.current || disabled) return;
    const request = active.current = new AbortController();
    setState({ loading: true });
    const timer = setTimeout(() => {
      if (active.current !== request) return;
      cancel();
      setState({ error: "读取原稿协商超时，请重新核对。" });
    }, 30_000);
    request.signal.onabort = () => clearTimeout(timer);
    try {
      const list = await readEditions(token, author, request.signal);
      if (active.current !== request) return;
      if (list.mode !== "list") throw new Error("返回的记录与作者稿次不符，请重新核对。");
      setState({ list });
    } catch (error) {
      if (active.current === request) setState({ error: errorText(error) || "读取原稿协商失败，请重新核对。" });
    } finally {
      clearTimeout(timer);
      if (active.current === request) active.current = null;
    }
  }

  return <div className="source-edition">
    <div className="se-line">
      <button type="button" aria-expanded={!!state} aria-controls={state ? id : undefined} disabled={disabled && !state}
        onClick={() => { if (state) { cancel(); setState(undefined); } else void read(); }}>
        <LayersIcon aria-hidden="true" />原稿协商和修订<ChevronRightIcon aria-hidden="true" />
      </button>
      {state && !("loading" in state) && <button type="button" disabled={disabled} onClick={() => void read()}>
        <ReloadIcon aria-hidden="true" />重新核对原稿
      </button>}
    </div>
    {state && <div className="se-report" id={id}>
      {"loading" in state ? <div role="status">正在核对原稿编号和发布轮次…</div>
        : "error" in state ? <div role="alert">{state.error}</div>
        : <Summary list={state.list} author={author} source={source} disabled={disabled} />}
    </div>}
  </div>;
}

function Summary({ list, author, source, disabled }: {
  list: List; author: ReturnType<typeof editionAuthor>; source: ResultSource; disabled?: boolean;
}) {
  const open = useEditions();
  const { editions, incomplete } = list;
  const byId = editions.find(item => item.result_id === source.result_id);
  const exact = byId?.published_turn === source.turn_id ? byId : undefined;
  const other = editions.some(item => item.result_id !== source.result_id);
  const sameTurn = editions.some(item => item.published_turn === source.turn_id);
  const counts = exact?.counts;
  return <>
    {incomplete && <div role="status">部分记录无法核对，仅显示已查到的协商。</div>}
    {counts ? <>
      <div>{counts.teams} 个读者团队 · {counts.threads} 条协商 · {counts.messages} 条消息</div>
      <div className="se-line">
        <span>待答复 {counts.pending_replies}</span><span>待确认 {counts.pending_confirmations}</span>
        <span>已采纳 {counts.accepted}</span><span>已结束 {counts.closed}</span>
      </div>
      {counts.accepted > 0 && open && <div className="se-hint">可在原稿协商中查看修订派工记录。</div>}
    </> : <div>{byId ? "成果编号相同，发布轮次不一致，无法核对这份原稿。"
      : sameTurn ? "同一发布轮次另有成果编号，未查到原编号的协商。"
      : incomplete ? "已查到的记录中没有这份原稿。"
      : editions.length ? "这份原稿暂无协商记录。" : "这位作者暂无协商记录。"}</div>}
    {open && (exact || other) && <div className="se-line">
      {exact && <button type="button" disabled={disabled} onClick={() => open({ ...author, mode: "view",
        result_id: exact.result_id, published_turn: exact.published_turn })}>打开原稿协商</button>}
      {other && <button type="button" disabled={disabled} onClick={() => open(author)}>作者其他稿次</button>}
    </div>}
  </>;
}
