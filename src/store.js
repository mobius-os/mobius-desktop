// What the app remembers between launches, in its own data folder:
// - the mobius.you token, encrypted with the computer's keychain (Keychain on
//   Mac, DPAPI on Windows, the Secret Service on Linux) through safeStorage;
// - plain preferences: the account's name and email, the last workspace, and
//   the window's position.

const fs = require('node:fs')
const path = require('node:path')

class Store {
  constructor(dir, safeStorage) {
    this.dir = dir
    this.safeStorage = safeStorage
    this.settingsFile = path.join(dir, 'settings.json')
    this.tokenFile = path.join(dir, 'session.bin')
    this.settings = this.#readSettings()
    this.token = null
  }

  #readSettings() {
    try {
      const value = JSON.parse(fs.readFileSync(this.settingsFile, 'utf8'))
      return value && typeof value === 'object' ? value : {}
    } catch {
      return {}
    }
  }

  #writeAtomic(file, data, mode) {
    fs.mkdirSync(this.dir, { recursive: true })
    const temp = `${file}.${process.pid}.tmp`
    fs.writeFileSync(temp, data, { mode })
    fs.renameSync(temp, file)
  }

  get(key) {
    return this.settings[key]
  }

  set(key, value) {
    if (value === undefined || value === null) delete this.settings[key]
    else this.settings[key] = value
    this.#writeAtomic(this.settingsFile, JSON.stringify(this.settings, null, 2), 0o600)
  }

  /** Reads the saved token once at startup; afterwards it is `token`. */
  async loadToken() {
    try {
      const data = fs.readFileSync(this.tokenFile)
      const { result, shouldReEncrypt } = await this.safeStorage.decryptStringAsync(data)
      this.token = result || null
      if (this.token && shouldReEncrypt) await this.saveToken(this.token)
    } catch {
      this.token = null
    }
    return this.token
  }

  async saveToken(token) {
    if (!(await this.safeStorage.isAsyncEncryptionAvailable())) {
      throw new Error('This computer has no keychain the app can use to keep you signed in.')
    }
    this.#writeAtomic(this.tokenFile, await this.safeStorage.encryptStringAsync(token), 0o600)
    this.token = token
  }

  clearAccount() {
    this.token = null
    fs.rmSync(this.tokenFile, { force: true })
    for (const key of ['account', 'lastWorkspace', 'workspaces']) delete this.settings[key]
    this.#writeAtomic(this.settingsFile, JSON.stringify(this.settings, null, 2), 0o600)
  }
}

module.exports = { Store }
