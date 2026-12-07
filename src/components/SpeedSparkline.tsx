interface Props {
  samples: number[];
}

export function SpeedSparkline({ samples }: Props) {
  const width = 260;
  const height = 44;
  const max = Math.max(1, ...samples);

  const points = samples
    .map((val, idx) => {
      const x = samples.length <= 1 ? width : (idx / (samples.length - 1)) * width;
      const y = height - (val / max) * (height - 6) - 3;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");

  return (
    <svg
      viewBox={`0 0 ${width} ${height}`}
      className="h-11 w-64 overflow-visible rounded-md border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-1"
      aria-label="Real-time download speed graph"
    >
      <polyline
        fill="none"
        stroke="#38BDF8"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        points={points || `0,${height - 3} ${width},${height - 3}`}
      />
    </svg>
  );
}
