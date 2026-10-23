import test from 'node:test'
import assert from 'node:assert/strict'
import { isElectronMainProcess, resolveDatabaseRuntimeMode } from './runtimeMode.ts'

function withEnv(values: Record<string, string | undefined>, run: () => void) {
  const previous = new Map<string, string | undefined>()

  for (const [key, value] of Object.entries(values)) {
    previous.set(key, process.env[key])

    if (value === undefined) {
      delete process.env[key]
    } else {
      process.env[key] = value
    }
  }

  try {
    run()
  } finally {
    for (const [key, value] of previous) {
      if (value === undefined) {
        delete process.env[key]
      } else {
        process.env[key] = value
      }
    }
  }
}

test('database runtime mode defaults to in-process outside Electron (tests keep the old path)', () => {
  withEnv({ RANKPEEK_DB_MODE: undefined, RANKPEEK_DB_INPROCESS: undefined }, () => {
    assert.equal(isElectronMainProcess(), false)
    assert.equal(resolveDatabaseRuntimeMode(), 'in-process')
    assert.equal(resolveDatabaseRuntimeMode('host-process'), 'host-process')
  })
})

test('database runtime mode honours the env switches', () => {
  withEnv({ RANKPEEK_DB_MODE: 'host-process', RANKPEEK_DB_INPROCESS: undefined }, () => {
    assert.equal(resolveDatabaseRuntimeMode(), 'host-process')
    // 显式参数优先级最高
    assert.equal(resolveDatabaseRuntimeMode('in-process'), 'in-process')
  })

  withEnv({ RANKPEEK_DB_MODE: undefined, RANKPEEK_DB_INPROCESS: '1' }, () => {
    assert.equal(resolveDatabaseRuntimeMode(), 'in-process')
  })

  withEnv({ RANKPEEK_DB_MODE: 'nonsense', RANKPEEK_DB_INPROCESS: undefined }, () => {
    assert.equal(resolveDatabaseRuntimeMode(), 'in-process')
  })
})
