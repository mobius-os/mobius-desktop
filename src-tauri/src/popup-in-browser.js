// Shown in a workspace's pop-up whose sign-in the app sent to the computer's
// browser (app.rs). The pop-up stays open, as the page that opened it takes a
// closed one for a cancelled sign-in. The link opens the sign-in once more, in
// case no browser came up.
;(() => {
  const root = document.documentElement
  root.style.colorScheme = 'light dark'
  const body = document.createElement('body')
  body.style.cssText = 'margin:0;padding:24px;box-sizing:border-box;min-height:100vh;display:grid;'
    + 'place-content:center;gap:12px;text-align:center;font:15px/1.5 system-ui,sans-serif'
  const title = document.createElement('h1')
  title.style.cssText = 'font-size:20px;margin:0'
  title.textContent = 'Continue in your browser'
  const text = document.createElement('p')
  text.style.margin = '0'
  text.textContent = 'Finish signing in there, then close this window.'
  const again = document.createElement('a')
  again.href = __URL__
  again.target = '_blank'
  again.rel = 'noopener noreferrer'
  again.textContent = 'Open the sign-in page again'
  body.append(title, text, again)
  document.title = 'Continue in your browser'
  root.replaceChild(body, document.body)
})()
