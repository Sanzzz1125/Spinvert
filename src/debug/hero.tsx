// Dev-only: the README image. http://localhost:1420/src/debug/hero.html
import type { ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { Ring } from "../rings/Ring";
import { RingNavigator } from "../rings/navigator";
import { CENTER, LABEL_RADIUS, sliceAngle } from "../rings/rings";
import "../app/app.css";
import "../rings/ring.css";
import "./hero.css";

const nav = new RingNavigator("office");
const start = nav.snapshot().view;
const a = sliceAngle(start, start.ring.items.findIndex((i) => i.id === "docx"));
nav.move(CENTER + Math.cos(a) * LABEL_RADIUS, CENTER + Math.sin(a) * LABEL_RADIUS, 1);
const aimed = nav.snapshot();

function Core({ title, sub, state = "" }: { title: string; sub?: string; state?: string }) {
  return (
    <div className={`core ${state}`}>
      <span className="core-title">{title}</span>
      {sub && <span className="core-sub">{sub}</span>}
    </div>
  );
}

function File({ kind, color, x, y, turn = 0 }: { kind: string; color: string; x: number; y: number; turn?: number }) {
  return (
    <div className="file" style={{ left: x, top: y, transform: `rotate(${turn}deg)`, ["--c" as string]: color }}>
      <i style={{ top: 18, width: 26 }} />
      <i style={{ top: 30, width: 48 }} />
      <i style={{ top: 42, width: 38 }} />
      <b>{kind}</b>
    </div>
  );
}

const Cursor = ({ x, y }: { x: number; y: number }) => (
  <svg className="cursor" style={{ left: x, top: y }} viewBox="0 0 20 24">
    <path d="M2 1v17l4.4-4 3 7 3.2-1.4-3-6.8H16z" fill="#111" stroke="#fff" strokeWidth="1.5" strokeLinejoin="round" />
  </svg>
);

const Arrow = ({ x }: { x: number }) => (
  <svg className="arrow" style={{ left: x }} viewBox="0 0 58 28">
    <path d="M3 14h50M42 4l11 10-11 10" />
  </svg>
);

const Step = ({ at, title, text, children }: { at: string; title: string; text: string; children: ReactNode }) => (
  <section className={`step ${at}`}>
    {children}
    <div className="caption">
      {title}
      <small>{text}</small>
    </div>
  </section>
);

createRoot(document.getElementById("root")!).render(
  <div className="hero">
    <Step at="one" title="Drag" text="any file onto the circle">
      <div className="scene"><div className="stage"><Core title="Drop" /></div></div>
      <File kind="PDF" color="#e5484d" x={72} y={130} turn={-9} />
      <Cursor x={128} y={204} />
    </Step>
    <Step at="two" title="Aim" text="a ring of formats opens around it">
      <div className="scene">
        <div className="stage">
          <Ring view={aimed.view} hovered={aimed.hovered} />
          <Core title="→ WORD" sub="1 file" state="dragging" />
        </div>
      </div>
    </Step>
    <Step at="three" title="Let go" text="saved next to the original">
      <div className="scene"><div className="stage"><Core title="Done ✓" sub="Click to show" state="done" /></div></div>
      <File kind="DOCX" color="#3a78ff" x={282} y={130} turn={8} />
    </Step>
    <Arrow x={410} />
    <Arrow x={1132} />
  </div>,
);
