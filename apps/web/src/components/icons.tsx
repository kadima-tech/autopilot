import type { SVGProps } from "react";

type P = SVGProps<SVGSVGElement> & { size?: number };

function Svg({ size = 16, children, ...rest }: P & { children: React.ReactNode }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.35}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      {...rest}
    >
      {children}
    </svg>
  );
}

export const IconSearch = (p: P) => (
  <Svg {...p}>
    <circle cx="6.8" cy="6.8" r="4.3" />
    <path d="m10 10 3.2 3.2" />
  </Svg>
);

export const IconBell = (p: P) => (
  <Svg {...p}>
    <path d="M4.1 11.2V7.5a3.9 3.9 0 0 1 7.8 0v3.7l1.1 1.4H3l1.1-1.4Z" />
    <path d="M6.7 12.8a1.4 1.4 0 0 0 2.6 0" />
  </Svg>
);

export const IconChevron = (p: P) => (
  <Svg {...p}>
    <path d="m4 6 4 4 4-4" />
  </Svg>
);

export const IconChevronRight = (p: P) => (
  <Svg {...p}>
    <path d="m6 4 4 4-4 4" />
  </Svg>
);

export const IconInbox = (p: P) => (
  <Svg {...p}>
    <path d="M2 9.2V12a1.5 1.5 0 0 0 1.5 1.5h9A1.5 1.5 0 0 0 14 12V9.2" />
    <path d="M2.4 9.2 3.8 3.6A1.5 1.5 0 0 1 5.3 2.5h5.4a1.5 1.5 0 0 1 1.5 1.1l1.4 5.6" />
    <path d="M2 9.2h3l.8 1.6h4.4l.8-1.6h3" />
  </Svg>
);

export const IconBranch = (p: P) => (
  <Svg {...p}>
    <circle cx="4.6" cy="3.6" r="1.7" />
    <circle cx="4.6" cy="12.4" r="1.7" />
    <circle cx="11.4" cy="6.2" r="1.7" />
    <path d="M4.6 5.3v5.4" />
    <path d="M11.4 7.9c0 2.2-1.9 3-4 3.2" />
  </Svg>
);

export const IconChat = (p: P) => (
  <Svg {...p}>
    <path d="M13.5 7.6c0 2.6-2.5 4.7-5.5 4.7-.6 0-1.2-.1-1.7-.2L3 13.3l.9-2.4A4.4 4.4 0 0 1 2.5 7.6C2.5 5 5 2.9 8 2.9s5.5 2.1 5.5 4.7Z" />
  </Svg>
);

export const IconSparkles = (p: P) => (
  <Svg {...p}>
    <path d="M6.2 2.4 7.1 5.1 9.8 6 7.1 6.9 6.2 9.6 5.3 6.9 2.6 6 5.3 5.1 6.2 2.4Z" />
    <path d="M11.8 8.8 12.4 10.6 14.2 11.2 12.4 11.8 11.8 13.6 11.2 11.8 9.4 11.2 11.2 10.6 11.8 8.8Z" />
  </Svg>
);

export const IconShield = (p: P) => (
  <Svg {...p}>
    <path d="M8 2.2 13 4v4c0 2.9-2 4.9-5 5.8-3-.9-5-2.9-5-5.8V4l5-1.8Z" />
    <path d="M8 6.4v2.2" />
    <path d="M8 10.3v.1" />
  </Svg>
);

export const IconRunning = (p: P) => (
  <Svg {...p}>
    <circle cx="8" cy="8" r="5.6" strokeDasharray="8 4" />
  </Svg>
);

export const IconClock = (p: P) => (
  <Svg {...p}>
    <circle cx="8" cy="8" r="5.7" />
    <path d="M8 4.8V8l2.2 1.4" />
  </Svg>
);

export const IconLayers = (p: P) => (
  <Svg {...p}>
    <path d="m8 2.2 6 3-6 3-6-3 6-3Z" />
    <path d="m2 8.6 6 3 6-3" />
    <path d="m2 11.6 6 3 6-3" />
  </Svg>
);

export const IconFilter = (p: P) => (
  <Svg {...p}>
    <path d="M2.6 3.4h10.8L9.2 8.3v4.1L6.8 11V8.3L2.6 3.4Z" />
  </Svg>
);

/** Hide an external ticket from the board without cancelling it. */
export const IconEyeOff = (p: P) => (
  <Svg {...p}>
    <path d="M2.2 8s2.2-3.6 5.8-3.6S13.8 8 13.8 8 11.6 11.6 8 11.6 2.2 8 2.2 8Z" />
    <circle cx="8" cy="8" r="1.9" />
    <path d="m3 3 10 10" />
  </Svg>
);

export const IconRefresh = (p: P) => (
  <Svg {...p}>
    <path d="M13.2 7.2A5.2 5.2 0 0 0 3.7 5.3L2.6 6.6" />
    <path d="M2.8 8.8a5.2 5.2 0 0 0 9.5 1.9l1.1-1.3" />
    <path d="M2.4 3.6v3.2h3.2M13.6 12.4V9.2h-3.2" />
  </Svg>
);

/** Project settings: the container above repositories, tasks and config. */
export const IconSettings = (p: P) => (
  <Svg {...p}>
    <circle cx="8" cy="8" r="2.2" />
    <path d="M8 1.9v1.4M8 12.7v1.4M1.9 8h1.4M12.7 8h1.4M3.7 3.7l1 1M11.3 11.3l1 1M12.3 3.7l-1 1M4.7 11.3l-1 1" />
  </Svg>
);

export const IconPanel = (p: P) => (
  <Svg {...p}>
    <rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.6" />
    <path d="M9.6 3.2v9.6" />
  </Svg>
);

export const IconPlus = (p: P) => (
  <Svg {...p}>
    <path d="M8 3.4v9.2M3.4 8h9.2" />
  </Svg>
);

export const IconX = (p: P) => (
  <Svg {...p}>
    <path d="m4.2 4.2 7.6 7.6M11.8 4.2l-7.6 7.6" />
  </Svg>
);

/** Four outward corners: open the artifact in the full-screen viewer. */
export const IconExpand = (p: P) => (
  <Svg {...p}>
    <path d="M2.8 6.2V2.8h3.4M9.8 2.8h3.4v3.4M2.8 9.8v3.4h3.4M13.2 9.8v3.4H9.8" />
  </Svg>
);

export const IconCheck = (p: P) => (
  <Svg {...p}>
    <path d="m3.4 8.4 3 3 6.2-6.8" />
  </Svg>
);

export const IconAlert = (p: P) => (
  <Svg {...p}>
    <circle cx="8" cy="8" r="5.7" />
    <path d="M8 5.2v3.4" />
    <path d="M8 10.9v.1" />
  </Svg>
);

export const IconCommit = (p: P) => (
  <Svg {...p}>
    <circle cx="8" cy="8" r="2.4" />
    <path d="M2.4 8h3.2M10.4 8h3.2" />
  </Svg>
);

export const IconFile = (p: P) => (
  <Svg {...p}>
    <path d="M4 2.4h5l3 3v8.2H4V2.4Z" />
    <path d="M9 2.4v3.2h3" />
  </Svg>
);

export const IconTerminal = (p: P) => (
  <Svg {...p}>
    <rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.6" />
    <path d="m5 6.4 2 1.8-2 1.8M8.8 10.4h2.4" />
  </Svg>
);

export const IconPlay = (p: P) => (
  <Svg {...p}>
    <path d="M5 3.6 12 8l-7 4.4V3.6Z" />
  </Svg>
);

export const IconStop = (p: P) => (
  <Svg {...p}>
    <rect x="4.4" y="4.4" width="7.2" height="7.2" rx="1.2" />
  </Svg>
);

export const IconImage = (p: P) => (
  <Svg {...p}>
    <rect x="2.2" y="3.2" width="11.6" height="9.6" rx="1.6" />
    <circle cx="5.6" cy="6.2" r="1.1" />
    <path d="m3 11.4 3.2-3 2.4 2.2 1.8-1.6 2.6 2.4" />
  </Svg>
);

export const IconArrowRight = (p: P) => (
  <Svg {...p}>
    <path d="M3.2 8h9.2M9.4 5l3 3-3 3" />
  </Svg>
);

export const IconArchive = (p: P) => (
  <Svg {...p}>
    <rect x="2.2" y="3.2" width="11.6" height="3.2" rx="1" />
    <path d="M3.4 6.4v6.2h9.2V6.4" />
    <path d="M6.3 9.1h3.4" />
  </Svg>
);

export const IconRestore = (p: P) => (
  <Svg {...p}>
    <rect x="2.2" y="3.2" width="11.6" height="3.2" rx="1" />
    <path d="M3.4 6.4v6.2h9.2V6.4" />
    <path d="M8 11.8V7.8M6.3 9.5 8 7.8l1.7 1.7" />
  </Svg>
);

export const IconBug = (p: P) => (
  <Svg {...p}>
    <rect x="5" y="5.2" width="6" height="7.8" rx="3" />
    <path d="M6.2 5.4a1.8 1.8 0 0 1 3.6 0" />
    <path d="M8 8v5" />
    <path d="M5 8.4H2.8M13.2 8.4H11M5.3 11.2l-2 1.3M10.7 11.2l2 1.3M5.3 6.2 3.6 4.9M10.7 6.2l1.7-1.3" />
  </Svg>
);
