/** The Hearth Monolith emblem: chamfered geometric housing around a lit vermilion core. */
export function BrandMark({ size = 26, className }: { size?: number; className?: string }) {
  return (
    <svg
      className={className ? `brand-mark ${className}` : "brand-mark"}
      width={size}
      height={size}
      viewBox="0 0 32 32"
      fill="none"
      aria-hidden
    >
      <path
        d="M9.5 3.5h13L28.5 9.5v13l-6 6h-13l-6-6v-13l6-6Z"
        stroke="currentColor"
        strokeWidth="2.8"
        strokeLinejoin="round"
      />
      <rect x="11" y="11" width="10" height="10" rx="2" fill="var(--accent, #e05a2b)" />
    </svg>
  );
}
