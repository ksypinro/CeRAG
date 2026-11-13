<template>
  <div>{{ msg }}</div>
</template>

<script lang="ts">
export default function setup() {
  const msg = "hello";
  return { msg };
}
</script>

<script type="application/json">{"a": 1}</script>
