# Recharge le PATH et VULKAN_SDK depuis le registre.
# Utile quand le terminal a été ouvert avant l'installation des prérequis.
# Usage : . .\scripts\env.ps1
$env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
$sdk = [Environment]::GetEnvironmentVariable('VULKAN_SDK', 'Machine')
if ($sdk) { $env:VULKAN_SDK = $sdk }
