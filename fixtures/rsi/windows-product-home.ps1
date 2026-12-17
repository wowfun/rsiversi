$ErrorActionPreference = 'Stop'
$root = $env:RSI_FIXTURE_ROOT
$user = [System.Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = [System.Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm(
    ('D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{0})' -f $user.Value),
    [System.Security.AccessControl.AccessControlSections]::Access)
$owner = [System.IO.Directory]::GetAccessControl($root).GetOwner([System.Security.Principal.SecurityIdentifier])
if (!$owner.Equals($user)) { $acl.SetOwner($user) }
[System.IO.Directory]::SetAccessControl($root, $acl)
[void][System.IO.Directory]::CreateDirectory($env:RSI_FIXTURE_DIRECTORY, $acl)
