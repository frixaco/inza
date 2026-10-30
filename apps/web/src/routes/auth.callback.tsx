import { Link, createFileRoute } from '@tanstack/react-router'
import { useEffect, useState } from 'react'
import { completeSignIn } from '../core/auth'
import { errorMessage } from '../core/errors'
import type { TabMessage } from '../core/protocol'
import { ErrorNotice } from '../components/Notice'

// The sign-in provider sends the browser back here with a code (PKCE).
export const Route = createFileRoute('/auth/callback')({ component: Callback })

function Callback() {
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    completeSignIn(new URLSearchParams(location.search)).then(
      // A full load: the new account opens its own database in every tab.
      (back) => {
        new BroadcastChannel('inza').postMessage({ type: 'reload' } satisfies TabMessage)
        location.replace(back)
      },
      (e) => setError(errorMessage(e)),
    )
  }, [])

  return (
    <main className="main">
      {error ? (
        <>
          <ErrorNotice error={error} />
          <Link to="/settings" className="btn">Back to settings</Link>
        </>
      ) : (
        <p className="t-meta">Signing in…</p>
      )}
    </main>
  )
}
