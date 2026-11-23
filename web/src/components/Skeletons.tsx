// The loading layouts: each has the size and rhythm of what replaces it, so nothing jumps when the data lands.
import { Skeleton, SkeletonGroup } from "./ui";

const WIDTHS = ["92%", "78%", "86%", "64%", "90%", "72%", "81%", "58%", "88%", "70%", "84%", "66%"];
const w = (i: number) => WIDTHS[i % WIDTHS.length];

/** The transcript pane while its events are fetched: a prompt, then an answer. */
export function TranscriptSkeleton() {
  return (
    <section className="sx-pane" aria-label="Transcript" aria-busy="true">
      <SkeletonGroup label="Loading the transcript" className="sk-transcript">
        <Skeleton w={44} h={11} />
        <Skeleton w="62%" h={16} />
        <span className="sk-gap" />
        <Skeleton w={72} h={11} />
        {[0, 1, 2, 3, 4].map((i) => <Skeleton key={i} w={w(i)} h={14} />)}
      </SkeletonGroup>
    </section>
  );
}

/** The recorded turns of an ended session without a transcript: the table header and a few 22px rows. */
export function TurnsSkeleton() {
  return (
    <SkeletonGroup label="Loading the recorded turns" className="sk-turns">
      {[0, 1, 2].map((i) => <Skeleton key={i} h={12} />)}
    </SkeletonGroup>
  );
}

/** The readout column: context (big figure), turn, money and changes sections. */
export function ReadoutSkeleton() {
  return (
    <SkeletonGroup label="Loading the readout" className="sk-readout">
      <div className="sk-sec"><Skeleton w={70} h={11} /><Skeleton w={150} h={52} /><Skeleton h={10} /><Skeleton h={12} /><Skeleton h={12} /></div>
      <div className="sk-sec"><Skeleton w={60} h={11} /><Skeleton h={22} /><Skeleton h={12} /><Skeleton h={12} /></div>
      <div className="sk-sec"><Skeleton w={64} h={11} /><Skeleton w={110} h={24} /><Skeleton h={12} /><Skeleton h={12} /></div>
      <div className="sk-sec"><Skeleton w={72} h={11} /><Skeleton h={12} /><Skeleton h={12} /></div>
    </SkeletonGroup>
  );
}

/** The Start screen's route rack: a group heading and 30px route rows. */
export function RoutesSkeleton() {
  return (
    <SkeletonGroup label="Loading routes" className="sk-routes">
      {[0, 1].map((g) => (
        <div key={g} className="sk-grp">
          <div className="sk-gh"><Skeleton w={96} h={11} /><Skeleton w={52} h={11} /></div>
          {[0, 1, 2, 3].map((i) => (
            <div key={i} className="sk-rt">
              <Skeleton w={10} h={10} round />
              <Skeleton w={w(i + g * 3)} h={13} />
              <Skeleton w={64} h={12} />
              <Skeleton w={72} h={12} />
              <Skeleton w={120} h={12} />
              <Skeleton w={36} h={12} />
            </div>
          ))}
        </div>
      ))}
    </SkeletonGroup>
  );
}

/** The Changes dialog's left list: three turn cards. */
export function TurnListSkeleton() {
  return (
    <SkeletonGroup label="Loading the changes" className="sk-tlist">
      {[0, 1, 2].map((i) => (
        <div key={i} className="sk-tn"><Skeleton w={96} h={20} /><Skeleton w={w(i)} h={12} /><Skeleton w={w(i + 4)} h={12} /><Skeleton w={110} h={11} /></div>
      ))}
    </SkeletonGroup>
  );
}

/** A diff's body: lines of 20px, as long as code lines are. */
export function DiffSkeleton({ lines = 14 }: { lines?: number }) {
  return (
    <SkeletonGroup label="Loading the diff" className="sk-diff">
      {Array.from({ length: lines }, (_, i) => <Skeleton key={i} w={w(i * 5 + 1)} h={12} />)}
    </SkeletonGroup>
  );
}

/** The whole right-hand pane of the Changes dialog before the changes arrive: file header and diff. */
export function DiffPaneSkeleton() {
  return (
    <div className="sx-dpane">
      <div className="fh"><Skeleton w="38%" h={14} /></div>
      <DiffSkeleton />
    </div>
  );
}

/** A table-like page body before its data arrives: `sections` headed card blocks of `rows` rows each `rowH` tall. */
export function SectionsSkeleton({ label, sections = 1, rows = 5, rowH = 56 }: { label: string; sections?: number; rows?: number; rowH?: number }) {
  return (
    <SkeletonGroup label={label} className="sk-sections">
      {Array.from({ length: sections }, (_, g) => (
        <div key={g} className="sk-block">
          <div className="sk-gh"><Skeleton w={110} h={12} /><Skeleton w={72} h={11} /></div>
          {Array.from({ length: rows }, (_, i) => (
            <div key={i} className="sk-row" style={{ height: rowH }}><Skeleton w={w(i + g)} h={13} /><Skeleton w={w(i + g + 5)} h={11} /></div>
          ))}
        </div>
      ))}
    </SkeletonGroup>
  );
}

/** Financial & Quota Studio loading skeleton matching the KPI hero strip and 2-column grid. */
export function MoneySkeleton() {
  return (
    <SkeletonGroup label="Loading what it costs" className="sk-money">
      <div className="sk-hero">
        {[0, 1, 2, 3].map((i) => (
          <div key={i} className="sk-kpi">
            <Skeleton w="54%" h={11} />
            <Skeleton w="46%" h={28} />
            <Skeleton w="76%" h={11} />
          </div>
        ))}
      </div>
      <div className="sk-two">
        <div className="sk-block">
          <div className="sk-gh"><Skeleton w={132} h={12} /><Skeleton w={88} h={11} /></div>
          {[0, 1, 2].map((i) => (
            <div key={i} className="sk-row" style={{ height: 68 }}>
              <Skeleton w={w(i)} h={14} />
              <Skeleton w="100%" h={8} />
              <Skeleton w="48%" h={10} />
            </div>
          ))}
        </div>
        <div className="sk-block">
          <div className="sk-gh"><Skeleton w={148} h={12} /><Skeleton w={80} h={11} /></div>
          {[0, 1, 2, 3].map((i) => (
            <div key={i} className="sk-row" style={{ height: 54 }}>
              <Skeleton w={w(i + 2)} h={13} />
              <Skeleton w="100%" h={6} />
            </div>
          ))}
        </div>
      </div>
    </SkeletonGroup>
  );
}

/** System Diagnostics loading skeleton matching the health banner and grouped diagnostic cards. */
export function DoctorSkeleton() {
  return (
    <SkeletonGroup label="Running the checks" className="sk-doctor">
      <div className="sk-banner">
        <div className="sk-banner-l">
          <Skeleton w={36} h={36} round />
          <div className="sk-banner-tx"><Skeleton w={180} h={16} /><Skeleton w={280} h={12} /></div>
        </div>
        <div className="sk-banner-r">
          <Skeleton w={72} h={26} />
          <Skeleton w={84} h={26} />
          <Skeleton w={72} h={26} />
          <Skeleton w={92} h={30} />
        </div>
      </div>
      <div className="sk-dr-cols">
        <div className="sk-block">
          <div className="sk-gh"><Skeleton w={128} h={12} /><Skeleton w={76} h={11} /></div>
          {[0, 1, 2].map((i) => (
            <div key={i} className="sk-row" style={{ height: 56 }}><Skeleton w={w(i)} h={13} /><Skeleton w={w(i + 4)} h={11} /></div>
          ))}
        </div>
        <div className="sk-block">
          <div className="sk-gh"><Skeleton w={116} h={12} /><Skeleton w={76} h={11} /></div>
          {[0, 1, 2, 3, 4].map((i) => (
            <div key={i} className="sk-row" style={{ height: 54 }}><Skeleton w={w(i + 1)} h={13} /><Skeleton w={w(i + 5)} h={11} /></div>
          ))}
        </div>
      </div>
    </SkeletonGroup>
  );
}

/** Rows of a rack or table whose header is already shown. */
export function RowsSkeleton({ label, rows = 5, rowH = 52 }: { label: string; rows?: number; rowH?: number }) {
  return (
    <SkeletonGroup label={label} className="sk-rows">
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="sk-row" style={{ height: rowH, paddingLeft: 14 }}><Skeleton w={w(i)} h={13} /><Skeleton w={w(i + 6)} h={11} /></div>
      ))}
    </SkeletonGroup>
  );
}

/** The Fleet rack while it loads: the same columns as a real row (screens/Fleet.tsx), so the header stays over its bars. */
export function RackSkeleton({ label, rows = 5 }: { label: string; rows?: number }) {
  const cols = ["70%", "60%", "60%", "70%", "70%", "70%", "80%", "70%", "60%"];
  return (
    <SkeletonGroup label={label} className="sk-rack">
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="mod"><div className="rk-row" aria-hidden="true">
          <span /><Skeleton round w={10} h={10} />
          {cols.map((c, j) => <Skeleton key={j} w={j === 0 ? w(i) : c} h={12} />)}
        </div></div>
      ))}
    </SkeletonGroup>
  );
}

/**
 * A heavy screen while its code is still on its way: the page head's place and rows of the screen's own rhythm, so
 * the chrome never sits over a blank page. Routes has its own board; the others share the page layout.
 */
export function ScreenSkeleton({ name }: { name: string }) {
  if (name === "routes") {
    return (
      <main className="rtx-pane rtx-centre" aria-busy="true" aria-label="Patch bay">
        <SkeletonGroup label="Loading routes" className="rtx-skel">
          {Array.from({ length: 6 }, (_, i) => <Skeleton key={i} h={210} w="100%" />)}
        </SkeletonGroup>
      </main>
    );
  }
  return (
    <main className="page-main" aria-busy="true">
      <section className="ph">
        <div className="ph-title"><Skeleton w={96} h={11} /><Skeleton w={260} h={32} style={{ marginTop: 10 }} /></div>
      </section>
      <div className="sk-page-wrap">
        {name === "fleet"
          ? <RackSkeleton label="Loading the agents" />
          : name === "money"
            ? <MoneySkeleton />
            : name === "doctor"
              ? <DoctorSkeleton />
              : <SectionsSkeleton label={`Loading ${name}`} sections={2} rows={4} rowH={52} />}
      </div>
    </main>
  );
}
